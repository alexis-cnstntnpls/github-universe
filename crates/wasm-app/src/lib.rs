//! # gu-wasm-app
//!
//! Surface wasm-bindgen du moteur GitHub Universe, exposée au navigateur.
//!
//! Le JS fournit :
//! - un élément `<canvas id="...">` ;
//! - un objet global `window.guCallbacks` avec les fonctions :
//!   `onRegionRequest(depth, code)`, `onStats(stats)`, `onPick(hit|null)`,
//!   `onLabels(labels)`, `onError(msg)`, `onDeviceLost(msg)`, `onReady(info)`.
//!
//! Le JS appelle ensuite les méthodes de `UniverseApp` (événements souris/
//! clavier, resize, recherche, etc.). Les tuiles binaires sont récupérées par
//! JS (`fetch`) puis injectées via `ingest_region(bytes)`.
#![cfg(target_arch = "wasm32")]

use gu_camera::CameraMode;
use gu_engine::{Engine, EngineConfig, Stats};
use serde::Serialize;
use std::cell::RefCell;
use std::rc::Rc;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use web_sys::HtmlCanvasElement;

/// État de navigation typé exposé à React (source de vérité = moteur).
#[derive(Serialize)]
pub struct NavState {
    /// 0 Universe, 1 Galaxy, 2 Cluster, 3 Repository, 4 Planet, 5 BlackHole
    pub sel_kind: u8,
    pub sel_id: u64,
    /// community_id de la vue isolée (0 = vue globale)
    pub focus_id: Option<u32>, // None = pas de vue isolée (0 = python, id valide)
    pub traveling: bool,
}

#[wasm_bindgen]
pub struct UniverseApp {
    inner: Rc<RefCell<Engine>>,
    raf: Rc<RefCell<Option<Closure<dyn FnMut()>>>>,
    running: Rc<RefCell<bool>>,
    last_t: Rc<RefCell<f64>>,
    labels: Rc<RefCell<Vec<gu_engine::LabelHit>>>,
}

/// Rend une frame puis remet à zéro les deltas d'input consommés.
fn frame_and_consume(e: &mut Engine, dt: f32) -> Stats {
    let s = e.frame(dt);
    e.input.look_dx = 0.0;
    e.input.look_dy = 0.0;
    e.input.pan_dx = 0.0;
    e.input.pan_dy = 0.0;
    e.input.wheel = 0.0;
    s
}

fn js_global() -> js_sys::Object {
    js_sys::global()
        .dyn_into::<js_sys::Object>()
        .unwrap_or_else(|_| js_sys::Object::new())
}

fn call_callback(name: &str, args: &[&JsValue]) {
    let g = js_global();
    if let Ok(cb_obj) = js_sys::Reflect::get(&g, &JsValue::from_str("guCallbacks")) {
        if let Ok(f) = js_sys::Reflect::get(&cb_obj, &JsValue::from_str(name)) {
            if let Ok(f) = f.dyn_into::<js_sys::Function>() {
                let arr = js_sys::Array::new();
                for a in args {
                    arr.push(a);
                }
                let _ = f.apply(&JsValue::NULL, &arr);
            }
        }
    }
}

#[wasm_bindgen]
impl UniverseApp {
    /// Vérifie que WebGPU est disponible ; renvoie les infos de l'adaptateur.
    #[wasm_bindgen(js_name = checkWebGPU)]
    pub async fn check_webgpu() -> JsValue {
        let Some(win) = web_sys::window() else {
            return JsValue::from_bool(false);
        };
        let gpu_val = js_sys::Reflect::get(win.navigator().as_ref(), &JsValue::from_str("gpu"))
            .unwrap_or(JsValue::UNDEFINED);
        if gpu_val.is_undefined() || gpu_val.is_null() {
            return JsValue::from_bool(false);
        }
        let Ok(f) = js_sys::Reflect::get(&gpu_val, &JsValue::from_str("requestAdapter"))
            .and_then(|f| f.dyn_into::<js_sys::Function>())
        else {
            return JsValue::from_bool(false);
        };
        let Ok(promise) = f.call0(&gpu_val).map(js_sys::Promise::from) else {
            return JsValue::from_bool(false);
        };
        match wasm_bindgen_futures::JsFuture::from(promise).await {
            Ok(v) if !v.is_null() && !v.is_undefined() => {
                let info =
                    js_sys::Reflect::get(&v, &JsValue::from_str("info")).unwrap_or(JsValue::NULL);
                let get = |o: &JsValue, k: &str| {
                    js_sys::Reflect::get(o, &JsValue::from_str(k))
                        .ok()
                        .and_then(|x| x.as_string())
                        .unwrap_or_default()
                };
                // Objet JS simple (pas une Map) : { supported, vendor, architecture, device, description }
                let obj = js_sys::Object::new();
                let set = |k: &str, val: JsValue| {
                    let _ = js_sys::Reflect::set(&obj, &JsValue::from_str(k), &val);
                };
                set("supported", JsValue::TRUE);
                set("vendor", JsValue::from_str(&get(&info, "vendor")));
                set(
                    "architecture",
                    JsValue::from_str(&get(&info, "architecture")),
                );
                set("device", JsValue::from_str(&get(&info, "device")));
                set("description", JsValue::from_str(&get(&info, "description")));
                obj.into()
            }
            _ => JsValue::from_bool(false),
        }
    }

    /// Crée l'application sur le canvas donné. `config_json` : EngineConfig partiel.
    /// Usage JS : `const app = await createApp("scene", "{}");`
    #[wasm_bindgen(js_name = createApp)]
    pub async fn create(canvas_id: &str, config_json: &str) -> Result<UniverseApp, JsValue> {
        console_error_panic_hook::set_once();
        let document = web_sys::window()
            .and_then(|w| w.document())
            .ok_or_else(|| JsValue::from_str("pas de document"))?;
        let el = document
            .get_element_by_id(canvas_id)
            .ok_or_else(|| JsValue::from_str(&format!("canvas #{canvas_id} introuvable")))?;
        let canvas: HtmlCanvasElement = el
            .dyn_into()
            .map_err(|_| JsValue::from_str("l'élément n'est pas un canvas"))?;

        let mut config = EngineConfig::default();
        if !config_json.is_empty() {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(config_json) {
                if let Some(w) = v.get("width").and_then(|x| x.as_u64()) {
                    config.width = w as u32;
                }
                if let Some(h) = v.get("height").and_then(|x| x.as_u64()) {
                    config.height = h as u32;
                }
                if let Some(b) = v.get("bloom").and_then(|x| x.as_bool()) {
                    config.bloom = b;
                }
                if let Some(s) = v.get("bloom_strength").and_then(|x| x.as_f64()) {
                    config.bloom_strength = s as f32;
                }
                if let Some(e) = v.get("exposure").and_then(|x| x.as_f64()) {
                    config.exposure = e as f32;
                }
                if let Some(q) = v.get("quality").and_then(|x| x.as_u64()) {
                    config.quality_tier = match q {
                        0 => gu_engine::QualityTier::Low,
                        1 => gu_engine::QualityTier::Medium,
                        3 => gu_engine::QualityTier::Ultra,
                        _ => gu_engine::QualityTier::High,
                    };
                    config.auto_quality = false;
                }
                if let Some(a) = v.get("auto_quality").and_then(|x| x.as_bool()) {
                    config.auto_quality = a;
                }
                if let Some(d) = v.get("debug_offscreen").and_then(|x| x.as_bool()) {
                    config.debug_offscreen = d;
                }
                if let Some(st) = v.get("debug_stage").and_then(|x| x.as_u64()) {
                    config.debug_stage = st as u8;
                }
            }
        }
        // taille du canvas = taille CSS * dpr
        let dpr = web_sys::window()
            .unwrap()
            .device_pixel_ratio()
            .max(1.0)
            .min(2.0);
        let rect = canvas.get_bounding_client_rect();
        config.width = ((rect.width() as f64 * dpr).max(1.0)) as u32;
        config.height = ((rect.height() as f64 * dpr).max(1.0)) as u32;
        canvas.set_width(config.width);
        canvas.set_height(config.height);

        let mut engine = Engine::new_canvas(canvas, config)
            .await
            .map_err(|e| JsValue::from_str(&format!("{e}")))?;

        // callbacks vers JS
        engine.callbacks.on_region_request = Box::new(|depth, code| {
            call_callback(
                "onRegionRequest",
                &[&JsValue::from(depth), &JsValue::from_f64(code as f64)],
            );
        });
        engine.callbacks.on_stats = Box::new(|stats: Stats| {
            if let Ok(v) = serde_wasm_bindgen::to_value(&stats) {
                call_callback("onStats", &[&v]);
            }
        });
        engine.callbacks.on_pick = Box::new(|hit| match hit {
            Some(h) => {
                if let Ok(v) = serde_wasm_bindgen::to_value(&h) {
                    call_callback("onPick", &[&v]);
                }
            }
            None => call_callback("onPick", &[&JsValue::NULL]),
        });
        let labels = Rc::new(RefCell::new(Vec::new()));
        {
            let labels = labels.clone();
            engine.callbacks.on_labels = Box::new(move |ls| {
                *labels.borrow_mut() = ls.clone();
                if let Ok(v) = serde_wasm_bindgen::to_value(&ls) {
                    call_callback("onLabels", &[&v]);
                }
            });
        }
        engine.callbacks.on_error = Box::new(|msg| {
            call_callback("onError", &[&JsValue::from_str(&msg)]);
        });
        engine.callbacks.on_device_lost = Box::new(|msg| {
            call_callback("onDeviceLost", &[&JsValue::from_str(&msg)]);
        });

        engine.clear_targets();
        let app = UniverseApp {
            inner: Rc::new(RefCell::new(engine)),
            raf: Rc::new(RefCell::new(None)),
            running: Rc::new(RefCell::new(false)),
            last_t: Rc::new(RefCell::new(0.0)),
            labels,
        };
        call_callback(
            "onReady",
            &[&serde_wasm_bindgen::to_value(&serde_json::json!({
                "device": app.inner.borrow().adapter_info,
                "width": app.inner.borrow().config.width,
                "height": app.inner.borrow().config.height,
            }))
            .unwrap_or(JsValue::NULL)],
        );
        Ok(app)
    }

    /// Démarre la boucle requestAnimationFrame.
    #[wasm_bindgen(js_name = start)]
    pub fn start(&mut self) {
        {
            let mut running = self.running.borrow_mut();
            if *running {
                return;
            }
            *running = true;
        }
        let app = self.inner.clone();
        let raf = self.raf.clone();
        let running = self.running.clone();
        let last_t = self.last_t.clone();
        let cb = Closure::wrap(Box::new(move || {
            if !*running.borrow() {
                return;
            }
            let now = web_sys::window().unwrap().performance().unwrap().now();
            let dt = {
                let mut lt = last_t.borrow_mut();
                let d = if *lt > 0.0 {
                    (now - *lt) / 1000.0
                } else {
                    1.0 / 60.0
                };
                *lt = now;
                d.clamp(0.0001, 0.1) as f32
            };
            let mut b = app.borrow_mut();
            frame_and_consume(&mut b, dt);
            // re-boucle
            let win = web_sys::window().unwrap();
            let cb = raf.borrow();
            if let Some(cb) = cb.as_ref() {
                let _ = win.request_animation_frame(cb.as_ref().unchecked_ref());
            }
        }) as Box<dyn FnMut()>);
        *self.raf.borrow_mut() = Some(cb);
        let win = web_sys::window().unwrap();
        if let Some(cb) = self.raf.borrow().as_ref() {
            let _ = win.request_animation_frame(cb.as_ref().unchecked_ref());
        }
    }

    #[wasm_bindgen(js_name = stop)]
    pub fn stop(&mut self) {
        *self.running.borrow_mut() = false;
    }

    /// Rend une frame manuellement (tests automatisés).
    #[wasm_bindgen(js_name = frameManual)]
    pub fn frame_manual(&mut self, dt: f32) -> JsValue {
        let stats = frame_and_consume(&mut self.inner.borrow_mut(), dt);
        serde_wasm_bindgen::to_value(&stats).unwrap_or(JsValue::NULL)
    }

    #[wasm_bindgen(js_name = resize)]
    pub fn resize(&mut self, width: u32, height: u32) {
        self.inner.borrow_mut().resize(width, height);
    }

    // ---- navigation ----

    #[wasm_bindgen(js_name = setMode)]
    pub fn set_mode(&mut self, mode: &str) {
        let m = match mode {
            "free" => CameraMode::Free,
            _ => CameraMode::Atlas,
        };
        self.inner.borrow_mut().set_mode(m);
    }

    #[wasm_bindgen(js_name = toggleMode)]
    pub fn toggle_mode(&mut self) {
        self.inner.borrow_mut().toggle_mode();
    }

    /// Touche enfoncée/relâchée. Codes : KeyW/KeyA/KeyS/KeyD, KeyZ/KeyQ (AZERTY),
    /// Space, ShiftLeft, ControlLeft, arrows.
    #[wasm_bindgen(js_name = setKey)]
    pub fn set_key(&mut self, code: &str, down: bool) {
        let mut e = self.inner.borrow_mut();
        let v = if down { 1.0 } else { 0.0 };
        match code {
            "KeyW" | "KeyZ" | "ArrowUp" => e.input.move_fwd = v,
            "KeyS" | "ArrowDown" => e.input.move_fwd = -v,
            "KeyD" | "ArrowRight" => e.input.move_strafe = v,
            "KeyA" | "KeyQ" | "ArrowLeft" => e.input.move_strafe = -v,
            "Space" => e.input.move_up = v,
            "ControlLeft" | "KeyC" => e.input.move_up = -v,
            "ShiftLeft" | "ShiftRight" => e.input.boost = down,
            _ => {}
        }
    }

    #[wasm_bindgen(js_name = lookDelta)]
    pub fn look_delta(&mut self, dx: f32, dy: f32) {
        let mut e = self.inner.borrow_mut();
        e.input.look_dx += dx;
        e.input.look_dy += dy;
    }

    #[wasm_bindgen(js_name = panDelta)]
    pub fn pan_delta(&mut self, dx: f32, dy: f32) {
        let mut e = self.inner.borrow_mut();
        e.input.pan_dx += dx;
        e.input.pan_dy += dy;
    }

    #[wasm_bindgen(js_name = wheel)]
    pub fn wheel(&mut self, delta_y: f32) {
        let mut e = self.inner.borrow_mut();
        e.input.wheel += -delta_y * 0.001;
    }

    /// Applique et remet à zéro les deltas accumulés (appelé chaque frame côté JS
    /// ou automatiquement dans la boucle RAF — ici on les consomme dans frame()).
    #[wasm_bindgen(js_name = consumeInput)]
    pub fn consume_input(&mut self) {
        let mut e = self.inner.borrow_mut();
        // les deltas sont consommés par camera.update via input ; on les remet à 0 après usage
        // (frame() les a lus) — frame_manual/RAF appellent ceci ensuite.
        e.input.look_dx = 0.0;
        e.input.look_dy = 0.0;
        e.input.pan_dx = 0.0;
        e.input.pan_dy = 0.0;
        e.input.wheel = 0.0;
    }

    // ---- picking / sélection ----

    /// Hover : requête de picking SANS effet de bord (curseur/bulle).
    #[wasm_bindgen(js_name = hover)]
    pub fn hover(&self, x: f32, y: f32) -> JsValue {
        match self.inner.borrow().hover(x, y) {
            Some(h) => serde_wasm_bindgen::to_value(&h).unwrap_or(JsValue::NULL),
            None => JsValue::NULL,
        }
    }

    #[wasm_bindgen(js_name = pick)]
    pub fn pick(&mut self, x: f32, y: f32) -> JsValue {
        match self.inner.borrow_mut().pick(x, y) {
            Some(h) => serde_wasm_bindgen::to_value(&h).unwrap_or(JsValue::NULL),
            None => JsValue::NULL,
        }
    }

    #[wasm_bindgen(js_name = flyToRepo)]
    pub fn fly_to_repo(&mut self, id: u64) -> bool {
        self.inner.borrow_mut().fly_to_repo(id)
    }

    #[wasm_bindgen(js_name = flyToPos)]
    pub fn fly_to_pos(&mut self, x: f64, y: f64, z: f64, dist: f64) {
        self.inner.borrow_mut().fly_to_pos([x, y, z], dist);
    }

    /// Vol vers une galaxie + VUE ISOLÉE par identité de communauté.
    /// `community` = communities.id (STABLE) — le filtrage n'est PAS
    /// géométrique : les étoiles de la communauté exacte sont mises en
    /// surbrillance, le reste de l'univers disparaît.
    #[wasm_bindgen(js_name = flyToGalaxy)]
    pub fn fly_to_galaxy(&mut self, community: u32, x: f64, y: f64, z: f64, radius: f64) {
        self.inner
            .borrow_mut()
            .fly_to_galaxy(community, [x, y, z], radius);
    }

    /// Annulation immédiate du voyage en cours (Échap) : arrêt sur place.
    #[wasm_bindgen(js_name = cancelTravel)]
    pub fn cancel_travel(&mut self) {
        self.inner.borrow_mut().cancel_travel();
    }

    /// Retour à la vue globale de l'univers (désactive l'isolation + vol vers [0,0,0]).
    #[wasm_bindgen(js_name = returnToUniverse)]
    pub fn return_to_universe(&mut self) {
        self.inner.borrow_mut().return_to_universe();
    }

    /// État de navigation typé (source de vérité) : selection kind/id,
    /// communauté isolée, voyage en cours — dérivé du moteur.
    #[wasm_bindgen(js_name = navigation)]
    pub fn navigation(&self) -> JsValue {
        let e = self.inner.borrow();
        let s = &e.selection;
        let v = serde_wasm_bindgen::to_value(&crate::NavState {
            sel_kind: match s {
                gu_engine::Selection::Universe => 0,
                gu_engine::Selection::Galaxy(_) => 1,
                gu_engine::Selection::Cluster(_) => 2,
                gu_engine::Selection::Repository(_) => 3,
                gu_engine::Selection::Planet(_) => 4,
                gu_engine::Selection::BlackHole => 5,
            },
            sel_id: match s {
                gu_engine::Selection::Galaxy(id) | gu_engine::Selection::Cluster(id) => *id as u64,
                gu_engine::Selection::Repository(id) | gu_engine::Selection::Planet(id) => *id,
                gu_engine::Selection::Universe | gu_engine::Selection::BlackHole => 0,
            },
            focus_id: e.focus.map(|f| f.community),
            traveling: e.camera.transition.is_some(),
        });
        v.unwrap_or(JsValue::NULL)
    }

    /// Action explicite « Visiter le projet phare » depuis la fiche galaxie.
    #[wasm_bindgen(js_name = visitGalaxyFlagship)]
    pub fn visit_galaxy_flagship(&mut self, x: f64, y: f64, z: f64, radius: f64) {
        self.inner
            .borrow_mut()
            .visit_galaxy_flagship([x, y, z], radius);
    }

    #[wasm_bindgen(js_name = select)]
    pub fn select(&mut self, id: Option<u64>) {
        self.inner.borrow_mut().select(id);
    }

    // ---- données ----

    #[wasm_bindgen(js_name = ingestMeta)]
    pub fn ingest_meta(&mut self, json: &str) -> Result<(), JsValue> {
        self.inner
            .borrow_mut()
            .ingest_meta_json(json)
            .map_err(|e| JsValue::from_str(&e.to_string()))
    }

    /// Ingère une tuile binaire. Renvoie le nombre d'étoiles.
    /// En cas d'échec (tuile corrompue, plus de slot), le résultat négatif
    /// est signalé à la machine d'état du streaming pour un retry avec
    /// backoff — la tuile ne reste jamais bloquée.
    #[wasm_bindgen(js_name = ingestRegion)]
    pub fn ingest_region(&mut self, bytes: &[u8]) -> Result<u32, JsValue> {
        let res = self.inner.borrow_mut().ingest_region(bytes);
        match res {
            Ok(n) => Ok(n as u32),
            Err(e) => {
                // en-tête GUR1 : depth à l'octet 8, code aux octets 16..24
                if bytes.len() >= 24 {
                    let code = u64::from_le_bytes(bytes[16..24].try_into().unwrap_or([0; 8]));
                    self.inner
                        .borrow_mut()
                        .on_region_result(bytes[8], code, false, false);
                }
                Err(JsValue::from_str(&e.to_string()))
            }
        }
    }

    /// Résultat d'une requête de région : alimente la machine d'état du
    /// streaming (ok=false → retry avec backoff ; empty=true → 404 confirmé,
    /// état terminal). À appeler pour TOUTE réponse du serveur qui n'aboutit
    /// pas à ingestRegion.
    #[wasm_bindgen(js_name = onRegionResult)]
    pub fn on_region_result(&mut self, depth: u8, code: f64, ok: bool, empty: bool) {
        let mut e = self.inner.borrow_mut();
        e.on_region_result(depth, code as u64, ok, empty);
    }

    /// Données synthétiques de test du moteur (clairement identifiées comme telles).
    #[wasm_bindgen(js_name = loadSynthetic)]
    pub fn load_synthetic(&mut self, n: u32, seed: u64) {
        self.inner.borrow_mut().load_synthetic(n as usize, seed);
    }

    // ---- réglages ----

    #[wasm_bindgen(js_name = setFilters)]
    pub fn set_filters(&mut self, json: &str) -> Result<(), JsValue> {
        self.inner
            .borrow_mut()
            .set_filters_json(json)
            .map_err(|e| JsValue::from_str(&e.to_string()))
    }

    #[wasm_bindgen(js_name = setQuality)]
    pub fn set_quality(&mut self, tier: u8) {
        let t = match tier {
            0 => gu_engine::QualityTier::Low,
            1 => gu_engine::QualityTier::Medium,
            3 => gu_engine::QualityTier::Ultra,
            _ => gu_engine::QualityTier::High,
        };
        let mut e = self.inner.borrow_mut();
        e.quality.set_tier(t); // wanted = t, auto = false (contrôleur v2)
    }

    /// Mode Auto réel : remonte progressivement jusqu'au plafond `cap`.
    #[wasm_bindgen(js_name = setQualityAuto)]
    pub fn set_quality_auto(&mut self, on: bool, cap: u8) {
        let t = match cap {
            0 => gu_engine::QualityTier::Low,
            1 => gu_engine::QualityTier::Medium,
            2 => gu_engine::QualityTier::High,
            _ => gu_engine::QualityTier::Ultra,
        };
        let mut e = self.inner.borrow_mut();
        e.quality.set_auto(on, t);
    }

    /// À appeler sur `visibilitychange`/reprise de focus : neutralise les
    /// mesures pour éviter une décision hâtive sur des frames aberrantes.
    #[wasm_bindgen(js_name = onVisibilityResume)]
    pub fn on_visibility_resume(&mut self) {
        self.inner.borrow_mut().on_visibility_resume();
    }

    #[wasm_bindgen(js_name = setBloom)]
    pub fn set_bloom(&mut self, on: bool, strength: f32) {
        let mut e = self.inner.borrow_mut();
        e.config.bloom = on;
        e.config.bloom_strength = strength;
    }

    #[wasm_bindgen(js_name = setExposure)]
    pub fn set_exposure(&mut self, exposure: f32) {
        self.inner.borrow_mut().config.exposure = exposure;
    }

    // ---- état ----

    #[wasm_bindgen(js_name = stats)]
    pub fn stats(&self) -> JsValue {
        serde_wasm_bindgen::to_value(&self.inner.borrow().stats()).unwrap_or(JsValue::NULL)
    }

    #[wasm_bindgen(js_name = cameraInfo)]
    pub fn camera_info(&self) -> JsValue {
        serde_wasm_bindgen::to_value(&self.inner.borrow().stats().camera).unwrap_or(JsValue::NULL)
    }

    #[wasm_bindgen(js_name = labels)]
    pub fn labels(&self) -> JsValue {
        serde_wasm_bindgen::to_value(&*self.labels.borrow()).unwrap_or(JsValue::NULL)
    }

    #[wasm_bindgen(js_name = galaxies)]
    pub fn galaxies(&self) -> JsValue {
        serde_wasm_bindgen::to_value(&self.inner.borrow().universe.galaxies)
            .unwrap_or(JsValue::NULL)
    }

    #[wasm_bindgen(js_name = meta)]
    pub fn meta(&self) -> JsValue {
        serde_wasm_bindgen::to_value(&self.inner.borrow().universe.meta).unwrap_or(JsValue::NULL)
    }

    /// Readback GPU asynchrone (nécessite debug_offscreen: true) → Uint8Array BGRA ou undefined.
    #[wasm_bindgen(js_name = readPixelsAsync)]
    pub async fn read_pixels_async(&self) -> Option<Vec<u8>> {
        self.inner.borrow().read_pixels_async().await
    }

    /// Erreurs de validation wgpu non capturées (vidées à chaque appel).
    #[wasm_bindgen(js_name = clearTargets)]
    pub fn clear_targets(&self) {
        self.inner.borrow().clear_targets();
    }

    #[wasm_bindgen(js_name = setDebugStage)]
    pub fn set_debug_stage(&self, stage: u8) {
        let mut e = self.inner.borrow_mut();
        e.config.debug_stage = stage;
        e.renderer.config.debug_stage = stage;
    }

    #[wasm_bindgen(js_name = debugClear)]
    pub fn debug_clear(&self, r: f32, g: f32, b: f32, a: f32) {
        self.inner.borrow().debug_clear(r, g, b, a);
    }

    #[wasm_bindgen(js_name = takeGpuErrors)]
    pub fn take_gpu_errors(&self) -> Vec<JsValue> {
        gu_engine::take_uncaptured()
            .into_iter()
            .map(|s| JsValue::from_str(&s))
            .collect()
    }

    #[wasm_bindgen(js_name = isDeviceLost)]
    pub fn is_device_lost(&self) -> bool {
        self.inner.borrow().is_device_lost()
    }

    #[wasm_bindgen(js_name = engineError)]
    pub fn last_error(&self) -> JsValue {
        JsValue::NULL
    }
}

// L'input est consommé par la boucle RAF : on remet les deltas à zéro à la fin de chaque frame.
// On branche ça en wrappant frame() côté JS (consumeInput appelé après chaque frame).
