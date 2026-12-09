//! # gu-engine
//!
//! Moteur de rendu de GitHub Universe (100 % Rust, wgpu, compilé aussi en
//! WebAssembly). Responsabilités :
//! - initialisation GPU (WebGPU navigateur / Vulkan natif pour les tests) ;
//! - boucle de rendu, uniforms caméra, traversée LOD de l'octree client ;
//! - streaming des tuiles de région (via callbacks vers JS) ;
//! - picking CPU par rayon, labels projetés, vol cinématique ;
//! - qualité adaptative, profiling (frame time, draw calls, instances) ;
//! - redimensionnement, perte de device, recréation des ressources.
//!
//! Le moteur fonctionne **nativement** (tests headless avec lavapipe) et en
//! **wasm32** (navigateur via WebGPU).

pub mod client_universe;
pub mod quality;
pub mod synthetic;

pub use client_universe::{ClientUniverse, LodParams, Tile};
pub use quality::{QualityController, QualityTier};

use glam::{DVec3, Mat4};
use gu_camera::{CameraInfo, CameraMode, CameraRig, HOME_DISTANCE, InputState};
use gu_data_model::{GalaxyShape, RepoId, UniverseMeta};
use gu_renderer::{
    DrawList, GalaxyInstGpu, GlobalsUniform, LinkVertGpu, MAX_GALAXIES, MAX_PLANETS, PlanetInstGpu,
    RenderConfig, Renderer, SYSTEM_SLOT, SysUniform, TILE_UNIFORM_ALIGN, TileUniform,
};
use gu_spatial::{Frustum, NodeCode};
use serde::Serialize;
use std::sync::{Arc, Mutex};
use thiserror::Error;
use web_time::Instant;
use wgpu::*;

// ---------------------------------------------------------------------------
// Config / erreurs / stats
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub width: u32,
    pub height: u32,
    pub render_scale: f32,
    pub bloom: bool,
    pub bloom_strength: f32,
    pub exposure: f32,
    pub star_scale: f32,
    pub density: f32,
    pub label_budget: usize,
    pub lod: LodParams,
    pub auto_quality: bool,
    pub quality_tier: QualityTier,
    /// Rendu vers une cible offscreen lisible (tests E2E wasm) au lieu de la surface.
    pub debug_offscreen: bool,
    /// 0 = normal ; 1 = fond seul vers la cible (debug E2E).
    pub debug_stage: u8,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            width: 1280,
            height: 720,
            render_scale: 1.0,
            bloom: true,
            bloom_strength: 0.11,
            exposure: 1.0,
            star_scale: 2.8,
            density: 1.0,
            label_budget: 48,
            lod: LodParams::default(),
            auto_quality: true,
            quality_tier: QualityTier::High,
            debug_offscreen: false,
            debug_stage: 0,
        }
    }
}

/// Erreurs GPU non capturées (validation wgpu), consultables depuis JS/wasm.
pub static UNCAPTURED_ERRORS: std::sync::OnceLock<std::sync::Mutex<Vec<String>>> =
    std::sync::OnceLock::new();

pub fn push_uncaptured(msg: String) {
    let m = UNCAPTURED_ERRORS.get_or_init(|| std::sync::Mutex::new(Vec::new()));
    let mut g = m.lock().unwrap();
    if g.len() < 50 {
        g.push(msg);
    }
}

pub fn take_uncaptured() -> Vec<String> {
    let m = UNCAPTURED_ERRORS.get_or_init(|| std::sync::Mutex::new(Vec::new()));
    std::mem::take(&mut *m.lock().unwrap())
}

#[derive(Debug, Error)]
pub enum EngineError {
    #[error("aucun adaptateur GPU disponible (WebGPU non supporté ?)")]
    NoAdapter,
    #[error("impossible de créer le device GPU: {0}")]
    NoDevice(String),
    #[error("surface invalide: {0}")]
    Surface(String),
    #[error("WebGPU non supporté par ce navigateur")]
    WebGPUNotSupported,
    #[error("erreur de tuile: {0}")]
    Tile(String),
    #[error("device perdu: {0}")]
    DeviceLost(String),
}

#[derive(Debug, Clone, Serialize)]
pub struct PickHit {
    pub id: RepoId,
    /// vide si le nom de la tuile n'est pas encore arrivé (profondeur < 3)
    pub name: String,
    pub pos: [f64; 3],
    pub screen: [f32; 2],
    /// 0 = étoile/repo hôte, 1 = galaxie, 2 = repo lié/planète
    pub kind: u8,
    /// rayon monde utile pour les galaxies (approche de vol), 0 sinon
    pub radius: f32,
}

#[derive(Debug, Clone, Serialize)]
pub struct LabelHit {
    pub id: RepoId,
    pub name: String,
    pub x: f32,
    pub y: f32,
    /// 0 = étoile (repo), 1 = galaxie (communauté)
    pub kind: u8,
    /// Identité de communauté de l'objet (galaxie propriétaire du repo,
    /// ou la galaxie elle-même) : en vue GLOBALE, un label/clic de repo
    /// doit ouvrir SA galaxie — le frontend route par cette identité.
    pub community: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct Stats {
    pub fps: f32,
    pub frame_ms: f32,
    pub draw_calls: usize,
    pub star_instances: u32,
    pub agg_instances: u32,
    pub tiles_loaded: usize,
    pub tiles_requested: usize,
    pub quality: u8,
    pub render_scale: f32,
    pub mode: String,
    pub camera: CameraInfoJson,
    pub synthetic: bool,
    pub device: String,
    pub frame_index: u64,
    // ---- état de navigation CENTRALISÉ (source de vérité unique) ----
    /// 0 = Universe, 1 = Galaxy, 2 = Cluster, 3 = Repository, 4 = Planet,
    /// 5 = BlackHole (voir `Selection`) — React dérive ses panneaux d'ICI.
    pub sel_kind: u8,
    pub sel_id: u64,
    /// community_id de la vue isolée (None = vue globale — 0 EST un id
    /// valide : python = communities.id 0)
    pub focus_id: Option<u32>,
    /// un voyage cinématique est en cours
    pub traveling: bool,
    /// log10 de l'échelle de vue (distance caméra-cible) — debug shaders
    pub view_scale: f32,
}

#[derive(Debug, Clone, Serialize)]
pub struct CameraInfoJson {
    pub mode: String,
    pub pos: [f64; 3],
    pub target: [f64; 3],
    pub distance: f64,
    pub speed: f64,
    pub transitioning: bool,
}

impl From<CameraInfo> for CameraInfoJson {
    fn from(c: CameraInfo) -> Self {
        Self {
            mode: format!("{:?}", c.mode).to_lowercase(),
            pos: c.pos,
            target: c.target,
            distance: c.distance,
            speed: c.speed,
            transitioning: c.transitioning,
        }
    }
}

/// Callbacks vers la couche JS (wasm-app les branche sur des fonctions JS).
pub struct Callbacks {
    pub on_region_request: Box<dyn FnMut(u8, u64)>, // (depth, code)
    pub on_stats: Box<dyn FnMut(Stats)>,
    pub on_pick: Box<dyn FnMut(Option<PickHit>)>,
    pub on_labels: Box<dyn FnMut(Vec<LabelHit>)>,
    pub on_error: Box<dyn FnMut(String)>,
    pub on_device_lost: Box<dyn FnMut(String)>,
}

impl Default for Callbacks {
    fn default() -> Self {
        Self {
            on_region_request: Box::new(|_, _| {}),
            on_stats: Box::new(|_| {}),
            on_pick: Box::new(|_| {}),
            on_labels: Box::new(|_| {}),
            on_error: Box::new(|_| {}),
            on_device_lost: Box::new(|_| {}),
        }
    }
}

// ---------------------------------------------------------------------------
// Engine
// ---------------------------------------------------------------------------

struct OffscreenTarget {
    tex: Texture,
    view: TextureView,
    readback: Buffer,
    bytes_per_row: u32,
}

pub struct Engine {
    pub device: Device,
    pub queue: Queue,
    pub adapter_info: String,
    surface: Option<Surface<'static>>,
    surface_config: Option<SurfaceConfiguration>,
    pub renderer: Renderer,
    pub camera: CameraRig,
    pub universe: ClientUniverse,
    pub input: InputState,
    pub config: EngineConfig,
    pub quality: QualityController,
    pub callbacks: Callbacks,
    pub selected: Option<RepoId>,
    pub hovered: Option<RepoId>,
    /// Sélection typée UNIQUE (source de vérité de la navigation) :
    /// Universe / Galaxy / Cluster / Repository / Planet / BlackHole.
    /// Un id de galaxie ne peut plus être traité comme un id de repo.
    pub selection: Selection,
    /// Vue galaxie isolée : Some quand l'utilisateur a cliqué une galaxie —
    /// le rendu masque le reste de l'univers, agrandit et met en surbrillance
    /// les étoiles de cette galaxie. Le filtrage des étoiles est par
    /// IDENTITÉ DE COMMUNAUTÉ EXACTE (`community`) ; la sphère sert aux
    /// couches décoratives (agrégats, liens, voile, trou noir) et au
    /// désengagement automatique (vol hors sphère). None = vue globale.
    pub focus: Option<FocusGalaxy>,
    /// filtres actifs : (ids de langages, seuil log-stars). Liste vide = tous.
    pub filter_langs: Vec<u32>,
    pub filter_min_stars_log: f32,
    filters_dirty: bool,
    time: f32,
    /// couloirs célestes des météores du fond (mise à jour CPU chaque frame).
    meteor_lanes: Vec<MeteorLane>,
    /// système planétaire courant (étoile sélectionnée + relations réelles).
    system: Option<StarSystem>,
    /// étoile voulue pour le système (retentative à l'arrivée des tuiles).
    system_want: Option<RepoId>,
    /// Position exacte visée au clic. Elle verrouille la caméra et le repère
    /// local sur la même coordonnée malgré la rotation continue de la galaxie.
    system_anchor: Option<(RepoId, DVec3)>,
    /// throttle des retentatives de construction (star_info est un scan).
    system_retry: f32,
    frame_ms_ema: f32,
    fps: f32,
    frame_index: u64,
    stats_accum: u64,
    offscreen: Option<OffscreenTarget>,
    device_lost: Arc<Mutex<bool>>,
}

// `Surface<'static>` : en wasm, la surface possède le canvas (ownership).
#[allow(clippy::large_enum_variant)]
pub enum Target {
    Headless {
        width: u32,
        height: u32,
    },
    #[cfg(target_arch = "wasm32")]
    Canvas(web_sys::HtmlCanvasElement),
}

// ---------------------------------------------------------------------------
// Météores du fond : 16 couloirs célestes déterministes (aucune donnée GitHub).
// Chaque couloir tire un météore par « cycle » court : un trait fin qui glisse
// sur un arc de grand cercle du ciel, indépendant de la caméra.
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Système planétaire : les relations RÉELLES d'un repo (liens pré-calculés du
// backend) deviennent des planètes en orbite autour de son étoile. Orbites
// animées sur GPU ; textures procédurales uniques par repo (seed = id) ;
// couleurs de langage réelles.
// ---------------------------------------------------------------------------

/// Galaxie visitée en vue isolée : identité RÉELLE (community_id) + géométrie.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FocusGalaxy {
    /// identifiant de communauté STABLE (communities.id)
    pub community: u32,
    /// centre monde de la galaxie (double précision côté CPU)
    pub center: [f64; 3],
    /// rayon de la sphère englobante (couches décoratives + désengagement)
    pub radius: f64,
}

/// Sélection typée — un identifiant de galaxie ne peut PLUS être traité
/// comme un identifiant de repository (audit P0 navigation) :
/// chaque classe d'objet a sa variante et son flux de navigation propre.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Selection {
    /// vue d'ensemble de l'univers (aucun objet ciblé)
    Universe,
    /// galaxie = communauté technologique (community_id)
    Galaxy(u32),
    /// amas au sein d'une galaxie (id de cluster)
    Cluster(u32),
    /// repository : son étoile canonique dans l'univers
    Repository(RepoId),
    /// planète : représentation LOCALE d'une relation — cible le repo lié
    /// (voyage vers SON étoile canonique, jamais une planète isolée)
    Planet(RepoId),
    /// trou noir central : point d'intérêt de la vue globale
    BlackHole,
}

struct SystemPlanet {
    id: RepoId,
    orbit: f32,
    radius: f32,
    strength: f32,
    color: u32, // couleur langage réelle du repo lié (RGBA8)
    phase0: f32,
    speed: f32,
    seed: f32,
    u: DVec3,
    v: DVec3,
}

struct StarSystem {
    star_id: RepoId,
    center: DVec3,
    star_size: f32,
    host_color: [f32; 3],
    host_seed: f32,
    host_activity: f32,
    host_pulse: f32,
    planets: Vec<SystemPlanet>,
    age: f32,
}

impl StarSystem {
    /// Anneaux d'orbites : segments LineList dans le plan orbital de chaque
    /// planète, LOCAUX à l'étoile (l'ancre vient de l'uniform de slot).
    fn ring_verts(&self) -> Vec<LinkVertGpu> {
        const SEG: usize = 96;
        let mut verts = Vec::with_capacity(SEG * 2 * self.planets.len());
        for p in &self.planets {
            // La luminosité de l'orbite représente la force de la relation.
            let alpha = 0.10 + 0.42 * p.strength;
            let mut pts: Vec<DVec3> = Vec::with_capacity(SEG);
            for k in 0..SEG {
                let a = (k as f64) / (SEG as f64) * std::f64::consts::TAU;
                pts.push(p.u * a.cos() * p.orbit as f64 + p.v * a.sin() * p.orbit as f64);
            }
            for k in 0..SEG {
                let a = pts[k];
                let b = pts[(k + 1) % SEG];
                verts.push(LinkVertGpu {
                    pos_w: [a.x as f32, a.y as f32, a.z as f32, alpha],
                    meta: [0, 1, 0, 0], // y = 1 => anneau orbital (toujours visible)
                });
                verts.push(LinkVertGpu {
                    pos_w: [b.x as f32, b.y as f32, b.z as f32, alpha],
                    meta: [0, 1, 0, 0],
                });
            }
        }
        verts
    }
}

/// Hash déterministe (SplitMix64) pour générer les couloirs.
fn mix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E3779B97F4A7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D049BB133111EB);
    x ^ (x >> 31)
}

struct MeteorLane {
    axis: glam::Vec3, // axe de l'arc de grand cercle
    base: glam::Vec3, // direction de départ de la tête
    cycle: f32,       // période du couloir (s)
    dur: f32,         // durée visible du tir (s)
    offset: f32,      // décalage de phase (s)
    arc: f32,         // distance angulaire du tir (rad)
    trail: f32,       // longueur de traînée derrière la tête (rad)
    width: f32,       // largeur angulaire du trait (rad)
    bright: f32,      // luminosité crête
}

fn meteor_lanes() -> Vec<MeteorLane> {
    let u01 = |v: u64| (v >> 11) as f32 / (1u64 << 53) as f32;
    // Huit événements animés + deux silhouettes lointaines + six corps 3D.
    let mut lanes = Vec::with_capacity(8);
    for i in 0..8u64 {
        let r0 = mix64(i.wrapping_mul(2654435761).wrapping_add(1));
        let r1 = mix64(r0);
        let r2 = mix64(r1);
        let r3 = mix64(r2);
        // base : point uniforme sur la sphère céleste
        let z = 1.0 - 2.0 * u01(r0);
        let phi = 6.283_185_5 * u01(r1);
        let s = (1.0 - z * z).max(0.0).sqrt();
        let base = glam::Vec3::new(s * phi.cos(), s * phi.sin(), z).normalize();
        // axe : perpendiculaire à base (le météore glisse dans ce plan)
        let refv = if base.z.abs() < 0.8 {
            glam::Vec3::Z
        } else {
            glam::Vec3::X
        };
        let axis = base.cross(refv).normalize();
        lanes.push(MeteorLane {
            axis,
            base,
            cycle: 7.0 + u01(r2) * 5.0, // 7–12 s : plusieurs passages simultanés
            dur: 1.55 + u01(r3) * 0.75, // traînée lisible 1,5–2,3 s
            offset: u01(r2.wrapping_add(7)) * 20.0, // étale les couloirs
            arc: 0.12 + u01(r3.wrapping_add(11)) * 0.10, // 0,12–0,22 rad
            trail: 0.085 + u01(r0.wrapping_add(3)) * 0.075,
            width: 0.00055 + u01(r1.wrapping_add(5)) * 0.00042,
            bright: 0.30 + 0.18 * u01(r0.wrapping_add(13)),
        });
    }
    lanes
}

impl Engine {
    /// Météores visibles à l'instant courant → tampon GPU du fond.
    fn update_meteors(&self) -> Vec<gu_renderer::MeteorGpu> {
        let t = self.time;
        let mut objects: Vec<gu_renderer::MeteorGpu> = self
            .meteor_lanes
            .iter()
            .map(|ln| {
                let ph = (t + ln.offset).rem_euclid(ln.cycle);
                let mut head_w = 0.0f32;
                let mut head = ln.base;
                let mut tail = ln.base;
                if ph < ln.dur {
                    let p = ph / ln.dur; // progression 0..1
                    // bosse douce : apparaît, culmine, disparaît
                    head_w = ln.bright * (p * std::f32::consts::PI).sin().powf(0.75);
                    let ang = ln.arc * p;
                    head = glam::Quat::from_axis_angle(ln.axis, ang) * ln.base;
                    tail = glam::Quat::from_axis_angle(ln.axis, ang - ln.trail) * ln.base;
                }
                let dir4 = |v: glam::Vec3, w: f32| [v.x, v.y, v.z, w];
                gu_renderer::MeteorGpu {
                    base: dir4(ln.base, ln.cycle),
                    head: dir4(head, head_w),
                    tail: dir4(tail, ln.width),
                }
            })
            .collect();

        // Deux comètes lointaines partagent la boucle des météores : aucune
        // seconde passe plein écran ni bruit procédural par pixel.
        let deep_specs = [
            ([-0.63, 0.41, -0.66], 0.0018, -4.0, [0.34, 0.70, 1.00]),
            ([-0.18, -0.42, -0.89], 0.0016, -4.0, [0.82, 0.42, 1.00]),
        ];
        for (i, (direction, radius, kind, color)) in deep_specs.into_iter().enumerate() {
            let head = glam::Vec3::from_array(direction).normalize();
            let reference = if head.y.abs() < 0.8 {
                glam::Vec3::Y
            } else {
                glam::Vec3::X
            };
            let tangent = head.cross(reference).normalize();
            let tail = (head - tangent * (0.045 + i as f32 * 0.008)).normalize();
            objects.push(gu_renderer::MeteorGpu {
                base: [color[0], color[1], color[2], kind],
                head: [head.x, head.y, head.z, radius],
                tail: [tail.x, tail.y, tail.z, i as f32 * 1.31 + 0.7],
            });
        }

        // Corps réellement positionnés autour du trou noir. Leur projection
        // caméra est calculée une fois sur CPU.
        let axis = glam::Vec3::new(0.101, 0.984, 0.147).normalize();
        let eu = axis.cross(glam::Vec3::X).normalize();
        let ev = axis.cross(eu).normalize();
        let cam = self.camera.position().as_vec3();
        let specs = [
            (285_000.0, 10_000.0, 0.095, 0.4, -1.0, [0.42, 0.34, 0.27]),
            (355_000.0, 15_500.0, -0.061, 2.2, -1.0, [0.31, 0.36, 0.43]),
            (440_000.0, 8_000.0, 0.044, 4.5, -1.0, [0.46, 0.39, 0.31]),
            (520_000.0, 6_500.0, -0.031, 1.1, -2.0, [0.32, 0.78, 1.00]),
            (610_000.0, 7_800.0, 0.022, 3.4, -5.0, [0.55, 0.74, 1.00]),
            (735_000.0, 9_200.0, -0.017, 5.2, -5.0, [1.00, 0.70, 0.38]),
        ];
        for (i, (orbit, radius, speed, phase, kind, color)) in specs.into_iter().enumerate() {
            let a = phase + t * speed;
            let vertical = axis * ((a * 0.73 + i as f32).sin() * orbit * 0.10);
            let pos = (eu * a.cos() + ev * a.sin()) * orbit + vertical;
            let velocity = (-eu * a.sin() + ev * a.cos()) * (speed.signum() * orbit);
            let tail = if kind < -1.5 {
                pos - velocity.normalize_or_zero() * 145_000.0 + pos.normalize_or_zero() * 42_000.0
            } else {
                pos
            };
            let rel = pos - cam;
            let center_dir = rel.normalize_or_zero();
            let angular_radius = radius / rel.length().max(1.0);
            let tail_dir = (tail - cam).normalize_or_zero();
            objects.push(gu_renderer::MeteorGpu {
                base: [color[0], color[1], color[2], kind],
                head: [center_dir.x, center_dir.y, center_dir.z, angular_radius],
                tail: [tail_dir.x, tail_dir.y, tail_dir.z, i as f32 * 1.73 + 0.4],
            });
        }
        objects
    }

    async fn init_gpu(
        backends: Backends,
        target: Target,
        #[cfg_attr(not(target_arch = "wasm32"), allow(unused_variables))] config: EngineConfig,
    ) -> Result<
        (
            Instance,
            Adapter,
            Device,
            Queue,
            Option<Surface<'static>>,
            Option<SurfaceConfiguration>,
            String,
        ),
        EngineError,
    > {
        let mut inst_desc = InstanceDescriptor::new_without_display_handle();
        inst_desc.backends = backends;
        let instance = Instance::new(inst_desc);
        let adapter = instance
            .request_adapter(&RequestAdapterOptions {
                power_preference: PowerPreference::HighPerformance,
                force_fallback_adapter: false,
                compatible_surface: None,
                ..Default::default()
            })
            .await
            .map_err(|_| EngineError::NoAdapter)?;
        let info = adapter.get_info();
        let adapter_info = format!("{} {} ({:?})", info.vendor, info.device, info.backend);
        let (device, queue) = adapter
            .request_device(&DeviceDescriptor {
                label: Some("github-universe"),
                required_features: Features::empty(),
                required_limits: Limits::default(),
                memory_hints: MemoryHints::Performance,
                ..Default::default()
            })
            .await
            .map_err(|e| EngineError::NoDevice(e.to_string()))?;

        let (surface, surface_config) = match target {
            Target::Headless { .. } => (None, None),
            #[cfg(target_arch = "wasm32")]
            Target::Canvas(canvas) => {
                let surface = instance
                    .create_surface(SurfaceTarget::Canvas(canvas))
                    .map_err(|e| EngineError::Surface(e.to_string()))?;
                let caps = surface.get_capabilities(&adapter);
                let format = caps
                    .formats
                    .iter()
                    .copied()
                    .find(|f| *f == TextureFormat::Bgra8Unorm)
                    .unwrap_or(caps.formats[0]);
                let sc = SurfaceConfiguration {
                    usage: TextureUsages::RENDER_ATTACHMENT,
                    format,
                    width: config.width,
                    height: config.height,
                    present_mode: PresentMode::Fifo,
                    desired_maximum_frame_latency: 2,
                    alpha_mode: caps
                        .alpha_modes
                        .first()
                        .copied()
                        .unwrap_or(CompositeAlphaMode::Opaque),
                    color_space: SurfaceColorSpace::Srgb,
                    view_formats: vec![],
                };
                surface.configure(&device, &sc);
                // SurfaceTarget::Canvas possède le canvas : la surface est 'static
                let surface: Surface<'static> = surface;
                (Some(surface), Some(sc))
            }
        };
        device.on_uncaptured_error(std::sync::Arc::new(|e| {
            push_uncaptured(format!("{:?}", e));
        }));
        Ok((
            instance,
            adapter,
            device,
            queue,
            surface,
            surface_config,
            adapter_info,
        ))
    }

    fn make_renderer(
        device: &Device,
        config: &EngineConfig,
        surface_format: TextureFormat,
    ) -> Renderer {
        Renderer::new(
            device,
            RenderConfig {
                width: config.width,
                height: config.height,
                render_scale: config.render_scale * config.quality_tier.render_scale(),
                bloom: config.bloom && config.quality_tier.bloom(),
                bloom_strength: config.bloom_strength,
                exposure: config.exposure,
                star_scale: config.star_scale,
                density: config.density,
                surface_format,
                debug_stage: config.debug_stage,
            },
        )
    }

    fn make_offscreen(device: &Device, width: u32, height: u32) -> OffscreenTarget {
        // The final LDR output is canvas-sized, regardless of HDR quality.
        let w = width.max(1);
        let h = height.max(1);
        let tex = device.create_texture(&TextureDescriptor {
            label: Some("offscreen"),
            size: Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Bgra8Unorm,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = tex.create_view(&Default::default());
        let bytes_per_row = (w * 4).div_ceil(256) * 256;
        let readback = device.create_buffer(&BufferDescriptor {
            label: Some("readback"),
            size: (bytes_per_row as u64) * (h as u64),
            usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        OffscreenTarget {
            tex,
            view,
            readback,
            bytes_per_row,
        }
    }

    /// Crée le moteur en rendu offscreen natif (tests/benchmarks headless).
    pub async fn new_headless(
        width: u32,
        height: u32,
        config: EngineConfig,
    ) -> Result<Self, EngineError> {
        let config = EngineConfig {
            width,
            height,
            ..config
        };
        let (_instance, _adapter, device, queue, surface, surface_config, adapter_info) =
            Self::init_gpu(
                Backends::PRIMARY,
                Target::Headless { width, height },
                config.clone(),
            )
            .await?;
        let device_lost = Arc::new(Mutex::new(false));
        {
            let flag = device_lost.clone();
            device.set_device_lost_callback(move |reason, msg| {
                *flag.lock().unwrap() = true;
                tracing::error!("device lost: {reason:?} {msg}");
            });
        }
        let renderer = Self::make_renderer(&device, &config, TextureFormat::Bgra8Unorm);
        let offscreen = Self::make_offscreen(&device, width, height);
        Ok(Self {
            device,
            queue,
            adapter_info,
            surface,
            surface_config,
            renderer,
            camera: CameraRig::new(),
            universe: ClientUniverse::default(),
            input: InputState::default(),
            quality: QualityController::new(config.quality_tier, config.auto_quality),
            callbacks: Callbacks::default(),
            selected: None,
            hovered: None,
            focus: None,
            selection: Selection::Universe,
            filter_langs: Vec::new(),
            filter_min_stars_log: 0.0,
            filters_dirty: true,
            time: 0.0,
            meteor_lanes: meteor_lanes(),
            system: None,
            system_want: None,
            system_anchor: None,
            system_retry: 0.0,
            frame_ms_ema: 16.7,
            fps: 60.0,
            frame_index: 0,
            stats_accum: 0,
            offscreen: Some(offscreen),
            device_lost,
            config,
        })
    }

    /// Crée le moteur sur un canvas navigateur (wasm32 + WebGPU).
    #[cfg(target_arch = "wasm32")]
    pub async fn new_canvas(
        canvas: web_sys::HtmlCanvasElement,
        config: EngineConfig,
    ) -> Result<Self, EngineError> {
        let (_instance, _adapter, device, queue, surface, surface_config, adapter_info) =
            Self::init_gpu(
                Backends::BROWSER_WEBGPU,
                Target::Canvas(canvas),
                config.clone(),
            )
            .await?;
        let device_lost = Arc::new(Mutex::new(false));
        {
            let flag = device_lost.clone();
            device.set_device_lost_callback(move |reason, msg| {
                *flag.lock().unwrap() = true;
                tracing::error!("device lost: {reason:?} {msg}");
            });
        }
        let surface_format = surface_config
            .as_ref()
            .map(|c| c.format)
            .unwrap_or(TextureFormat::Bgra8Unorm);
        let renderer = Self::make_renderer(&device, &config, surface_format);
        let offscreen = if config.debug_offscreen {
            Some(Self::make_offscreen(&device, config.width, config.height))
        } else {
            None
        };
        Ok(Self {
            device,
            queue,
            adapter_info,
            surface,
            surface_config,
            renderer,
            camera: CameraRig::new(),
            universe: ClientUniverse::default(),
            input: InputState::default(),
            quality: QualityController::new(config.quality_tier, config.auto_quality),
            callbacks: Callbacks::default(),
            selected: None,
            hovered: None,
            focus: None,
            selection: Selection::Universe,
            filter_langs: Vec::new(),
            filter_min_stars_log: 0.0,
            filters_dirty: true,
            time: 0.0,
            meteor_lanes: meteor_lanes(),
            system: None,
            system_want: None,
            system_anchor: None,
            system_retry: 0.0,
            frame_ms_ema: 16.7,
            fps: 60.0,
            frame_index: 0,
            stats_accum: 0,
            offscreen,
            device_lost,
            config,
        })
    }

    /// Reprise d'onglet/focus : les mesures de qualité repartent neutres.
    pub fn on_visibility_resume(&mut self) {
        self.quality.on_resume();
    }

    pub fn is_device_lost(&self) -> bool {
        *self.device_lost.lock().unwrap()
    }

    pub fn surface_format(&self) -> TextureFormat {
        self.surface_config
            .as_ref()
            .map(|c| c.format)
            .unwrap_or(TextureFormat::Bgra8Unorm)
    }

    // -----------------------------------------------------------------------
    // Streaming / données
    // -----------------------------------------------------------------------

    /// Ingère les métadonnées globales + la liste des galaxies (JSON).
    pub fn ingest_meta_json(&mut self, json: &str) -> Result<(), EngineError> {
        #[derive(serde::Deserialize)]
        struct MetaPack {
            meta: UniverseMeta,
            #[serde(default)]
            galaxies: Vec<gu_data_model::GalaxyInfo>,
        }
        let pack: MetaPack =
            serde_json::from_str(json).map_err(|e| EngineError::Tile(format!("meta: {e}")))?;
        self.universe.meta = Some(pack.meta);
        self.universe.galaxies = pack.galaxies;
        self.upload_galaxy_catalog();
        Ok(())
    }

    /// Synchronise le catalogue CPU vers les impostors GPU et choisit un axe
    /// d'accueil dégagé. Cette voie est commune aux données GitHub et à la
    /// démo synthétique : sans elle, la démo n'affichait que des points.
    fn upload_galaxy_catalog(&mut self) {
        // impostors de vue lointaine : instances STATIQUES dérivées du méta —
        // base réelle du disque (layout), teinte du langage dominant, activité
        // Le buffer est indexé par community_id : le shader des repositories
        // retrouve ainsi directement la même base, le même centre et la même
        // vitesse de rotation que le voile galactique.
        let max_id = self
            .universe
            .galaxies
            .iter()
            .map(|g| g.id as usize)
            .filter(|id| *id < MAX_GALAXIES)
            .max();
        let empty = GalaxyInstGpu {
            center_size: [0.0; 4],
            color_shape: [0.0; 4],
            eu_wind: [0.0; 4],
            ev_pitch: [0.0; 4],
            en_act: [0.0; 4],
            meta: [0.0; 4],
        };
        let mut inst = vec![empty; max_id.map_or(0, |id| id + 1)];
        for g in &self.universe.galaxies {
            let index = g.id as usize;
            if index >= inst.len() {
                continue;
            }
            let shape_id: f32 = match g.shape {
                GalaxyShape::Spiral => 0.0,
                GalaxyShape::Elliptical => 1.0,
                GalaxyShape::Irregular => 2.0,
                GalaxyShape::Cloud => 3.0,
                GalaxyShape::Ring => 4.0,
            };
            let b = &g.basis;
            inst[index] = GalaxyInstGpu {
                center_size: [
                    g.centroid[0] as f32,
                    g.centroid[1] as f32,
                    g.centroid[2] as f32,
                    (g.radius * 1.10) as f32,
                ],
                color_shape: [
                    g.color[0] as f32 / 255.0,
                    g.color[1] as f32 / 255.0,
                    g.color[2] as f32 / 255.0,
                    shape_id,
                ],
                // wind 1.55 / pitch 0.07 : constantes PARTAGÉES avec
                // l'équation des bras du layout (crates/universe)
                eu_wind: [b[0][0] as f32, b[0][1] as f32, b[0][2] as f32, 1.55],
                ev_pitch: [b[1][0] as f32, b[1][1] as f32, b[1][2] as f32, 0.07],
                en_act: [
                    b[2][0] as f32,
                    b[2][1] as f32,
                    b[2][2] as f32,
                    g.activity.clamp(0.0, 1.0),
                ],
                meta: [(g.id + 1) as f32, (2 + g.id % 3) as f32, 0.07, 0.0],
            };
        }
        self.renderer.write_galaxies(&self.queue, &inst);

        // ACCUEIL DÉGAGÉ (audit UX « le trou noir se barre du centre ») :
        // l'axe de visée du trou noir central ne doit être bouché par aucune
        // galaxie brillante — sinon la première vue de l'univers montre une
        // galaxie plein écran qui MASQUE l'ombre (constaté sur l'axe home
        // par défaut : « Systèmes & langages — dotnet » à cos 0.99 de l'axe).
        // Choisit l'orientation la plus dégagée, uniquement si la caméra est
        // encore en état d'accueil vierge (jamais en cours d'exploration).
        if self.camera.is_pristine_home() && !self.universe.galaxies.is_empty()
            && let Some((yaw, pitch)) = self.choose_home_orientation() {
                self.camera.set_home_orientation(yaw, pitch);
            }
    }

    /// Orientation d'accueil la plus DÉGAGÉE : l'axe de visée caméra→[0,0,0]
    /// TRAVERSE L'UNIVERS ENTIER — il ne doit pénétrer AUCUN disque
    /// galactique NI DU CÔTÉ VISÉ (trou noir) NI DU CÔTÉ ANTIPÔDE (le fond
    /// de la scène, derrière le trou noir : un impostor de galaxie sur
    /// l'antipode s'intercale DEVANT le trou noir et masque totalement son
    /// ombre — constaté : voile plein écran, « le trou noir se barre du
    /// centre »). Rayon angulaire réel de chaque galaxie + marge.
    fn choose_home_orientation(&self) -> Option<(f64, f64)> {
        // (poids, direction centre, demi-angle du disque étendu + marge)
        let gals: Vec<(f64, DVec3, f64)> = self
            .universe
            .galaxies
            .iter()
            .map(|g| {
                let c = DVec3::from(g.centroid);
                let dist = c.length().max(1.0);
                (
                    (g.count.max(1) as f64).ln().max(1.0),
                    c / dist,
                    ((g.radius * 1.45) / dist).atan() + 0.20,
                )
            })
            .collect();
        if gals.is_empty() {
            return None;
        }
        use std::f64::consts::TAU;
        let mut best: Option<(f64, f64, f64)> = None; // (coût, yaw, pitch)
        for k in 0..32u32 {
            let yaw = k as f64 * TAU / 32.0;
            for pitch in [-0.28f64, -0.1, 0.1, 0.28] {
                let dir = gu_camera::dir_from_yaw_pitch(yaw, pitch);
                let mut cost = 0.0;
                for sign in [1.0f64, -1.0] {
                    let axis = dir * sign;
                    for (w, c, ext) in &gals {
                        let cos_axis = axis.dot(*c);
                        let cos_cut = ext.cos().min(0.999);
                        if cos_axis > cos_cut {
                            // pénalité progressive dès que l'axe (ou son
                            // antipode) pénètre le disque d'une galaxie
                            cost += w * (cos_axis - cos_cut) / (1.0 - cos_cut);
                        }
                    }
                }
                cost += pitch.abs() * 0.2; // départage : cadrage léger préféré
                if best.is_none_or(|(b, _, _)| cost < b) {
                    best = Some((cost, yaw, pitch));
                }
            }
        }
        best.map(|(_, y, p)| (y, p))
    }

    /// Ingère une tuile binaire (GUR1) et upload ses buffers GPU.
    /// Renvoie le nombre d'étoiles ingérées.
    pub fn ingest_region(&mut self, bytes: &[u8]) -> Result<usize, EngineError> {
        let n = self
            .universe
            .ingest_region(bytes)
            .map_err(|e| EngineError::Tile(e.to_string()))?;
        // récupère le code de la tuile ingérée (dernier élément inséré)
        // on le retrouve via le décodage de l'en-tête
        let code = NodeCode {
            depth: bytes[8],
            code: u64::from_le_bytes(bytes[16..24].try_into().unwrap()),
        };
        let slot = self
            .universe
            .acquire_slot(code)
            .ok_or_else(|| EngineError::Tile("plus de slots GPU disponibles".into()))?;
        let (stars, aggs, links) = self.universe.gpu_buffers(code);
        self.renderer
            .upload_tile(&self.device, &self.queue, slot, &stars, &aggs, &links);
        if let Some(t) = self.universe.tiles.get_mut(&code) {
            t.slot = Some(slot);
        }
        Ok(n)
    }

    /// Résultat d'une requête de tuile (succès=ingest_region, échec=retry,
    /// vide=terminal). Branché sur la machine d'état du streaming.
    pub fn on_region_result(&mut self, depth: u8, code: u64, ok: bool, empty: bool) {
        self.universe.on_region_result(depth, code, ok, empty);
    }

    /// Nouvelle version du layout : les états terminaux (vides confirmés)
    /// redeviennent demandables.
    pub fn reset_streaming(&mut self) {
        self.universe.reset_streaming();
    }

    /// Charge les données synthétiques de test du moteur (clairement identifiées).
    pub fn load_synthetic(&mut self, n: usize, seed: u64) {
        let (meta, galaxies, tiles) = synthetic::build_tiles(n, seed);
        self.universe.no_stream = true;
        self.universe.meta = Some(meta);
        self.universe.galaxies = galaxies;
        self.upload_galaxy_catalog();
        for t in &tiles {
            let _ = self.ingest_region(t);
        }
    }

    /// Catalogue courant, utile aux intégrations natives et aux captures
    /// déterministes (l'API Web expose la même information via WASM).
    pub fn galaxy_catalog(&self) -> &[gu_data_model::GalaxyInfo] {
        &self.universe.galaxies
    }

    // -----------------------------------------------------------------------
    // Navigation
    // -----------------------------------------------------------------------

    pub fn set_mode(&mut self, mode: CameraMode) {
        self.camera.set_mode(mode);
    }

    pub fn toggle_mode(&mut self) {
        let m = match self.camera.mode {
            CameraMode::Atlas => CameraMode::Free,
            CameraMode::Free => CameraMode::Atlas,
        };
        self.camera.set_mode(m);
    }

    /// Retour explicite à la vue globale de l'univers : désactive l'isolation,
    /// désélectionne le système éventuel et vole vers le centre galactique.
    pub fn return_to_universe(&mut self) {
        self.focus = None;
        self.apply_selection(Selection::Universe);
        // Le bouton « Univers » retrouve exactement le cadrage d'accueil :
        // toute la carte tient à l'écran, à la limite du zoom atlas.
        self.camera.fly_to(DVec3::ZERO, HOME_DISTANCE);
    }

    pub fn fly_to_pos(&mut self, pos: [f64; 3], approach_dist: f64) {
        // un vol dont la destination sort de la galaxie visitée (p.ex. retour
        // à la vue globale) réaffiche l'univers entier
        self.clear_focus_if_outside(pos);
        self.camera.fly_to(DVec3::from(pos), approach_dist);
    }

    /// Sort de la vue galaxie isolée si `pos` est hors de sa sphère (×1.15).
    fn clear_focus_if_outside(&mut self, pos: [f64; 3]) {
        if let Some(f) = self.focus
            && (DVec3::from(pos) - DVec3::from(f.center)).length() > f.radius * 1.15 {
                self.focus = None;
            }
    }

    /// Vol vers une galaxie. SANS sélection automatique : l'utilisateur
    /// observe la galaxie (fiche galaxie ouverte) et décide ensuite s'il
    /// visite son projet phare via `visit_galaxy_flagship`.
    /// Active la VUE ISOLÉE : les étoiles de la communauté `community`
    /// (IDENTITÉ EXACTE — pas une sphère géométrique) sont agrandies et
    /// mises en surbrillance, le reste de l'univers disparaît.
    pub fn fly_to_galaxy(&mut self, community: u32, pos: [f64; 3], radius: f64) {
        let r = radius.max(1000.0);
        self.focus = Some(FocusGalaxy {
            community,
            center: pos,
            radius: r,
        });
        // La vue isolée ne montre QUE cette galaxie : un système planétaire
        // sélectionné ailleurs (planètes d'un repo d'une autre communauté)
        // est désélectionné pour éviter les planètes fantômes.
        let mut drop_system = false;
        if let Some(id) = self.selected {
            match self.universe.by_id.get(&id) {
                Some((spos, _)) => {
                    drop_system = (DVec3::from(*spos) - DVec3::from(pos)).length() > r * 1.05;
                }
                None => drop_system = true, // repo non chargé : pas de fantôme
            }
        }
        if drop_system {
            self.select(None);
        }
        let view_direction = self
            .universe
            .galaxies
            .iter()
            .find(|g| g.id == community)
            .map(|g| {
                let eu = DVec3::from(g.basis[0]);
                let ev = DVec3::from(g.basis[1]);
                let mut en = DVec3::from(g.basis[2]);
                if en.dot(self.camera.forward()) < 0.0 {
                    en = -en;
                }
                (en * 0.80 + eu * 0.46 + ev * 0.20).normalize_or_zero()
            })
            .unwrap_or_else(|| self.camera.forward());
        self.camera.fly_to_oriented(
            DVec3::from(pos),
            (radius * 1.6).max(20000.0),
            view_direction,
        );
    }

    /// Action EXPLICITE « Visiter le projet phare » d'une galaxie : cherche
    /// le repo le plus populaire chargé autour du centre (vraies données)
    /// puis vole vers lui et sélectionne son système. C'est l'utilisateur
    /// qui la déclenche — plus de chaînage automatique.
    pub fn visit_galaxy_flagship(&mut self, pos: [f64; 3], radius: f64) {
        let center = DVec3::from(pos);
        if let Some(id) = self.universe.biggest_star_near(center, radius.max(12000.0)) {
            if let Some(target) = self.displayed_repo_position(id) {
                self.camera.fly_to(DVec3::from(target), 130.0);
            }
            self.select(Some(id));
        }
        // pas de flagship chargé : les tuiles arrivent, l'appelant affichera
        // l'état (retour bool plus tard si nécessaire — ici silencieux côté
        // caméra mais la sélection n'est pas forcée)
    }

    /// Picking des planètes orbitales (positions recalculées CPU, même
    /// formule que le vertex shader, en double précision).
    fn pick_planet(
        &self,
        sys: &StarSystem,
        px: f32,
        py: f32,
        vp: Mat4,
        w: f32,
        h: f32,
        proj_scale: f32,
    ) -> Option<PickHit> {
        let cam = self.camera.position();
        let mut best: Option<(f32, &SystemPlanet, [f64; 3], [f32; 2])> = None;
        for p in &sys.planets {
            let ang = (p.phase0 + p.speed * self.time) as f64;
            let off = (p.u * ang.cos() + p.v * ang.sin()) * p.orbit as f64;
            let pos = sys.center + off;
            let rel = (pos - cam).as_vec3();
            let Some((sx, sy, _z)) = gu_spatial::project(rel, vp, w, h) else {
                continue;
            };
            let dx = sx - px;
            let dy = sy - py;
            let d2 = dx * dx + dy * dy;
            // rayon cliquable = rayon projeté réel + tolérance
            let dist = (pos - cam).length() as f32;
            let rpix = (p.radius * proj_scale / dist.max(1.0)).max(7.0);
            if d2 < rpix * rpix && d2 < best.as_ref().map_or(f32::MAX, |(b, _, _, _)| *b) {
                best = Some((d2, p, pos.to_array(), [sx, sy]));
            }
        }
        best.map(|(_, p, pos, screen)| PickHit {
            id: p.id,
            name: self
                .universe
                .by_id
                .get(&p.id)
                .map(|(_, n)| n.clone())
                .unwrap_or_default(),
            pos,
            screen,
            kind: 2, // planète = représentation LOCALE d'une relation : type distinct
            radius: 0.0,
        })
    }

    pub fn fly_to_repo(&mut self, id: RepoId) -> bool {
        if let Some(target) = self.displayed_repo_position(id) {
            // voler vers un repo hors de la galaxie visitée (recherche, projet
            // similaire) → retour à l'univers complet
            self.clear_focus_if_outside(target);
            // Cadrage ESTIMÉ depuis la taille réelle de l'étoile (l'audit
            // dénonçait la distance fixe 130 : le système de react/react
            // s'étend à ~180 unités — vue « trop zoomée », planètes hors
            // champ). Le recadrage exact a lieu dès que le système réel est
            // construit (update_system_state → adjust_travel_distance).
            let star_size = self
                .universe
                .star_info(id)
                .map(|(s, _)| s.size.max(0.6) as f64)
                .unwrap_or(4.0);
            let est_extent = star_size * 7.6; // ~7-8 planètes avant les vraies relations
            self.camera.fly_to(
                DVec3::from(target),
                system_frame_distance(est_extent).max(35.0),
            );
            self.system_anchor = Some((id, DVec3::from(target)));
            self.select(Some(id));
            true
        } else {
            false
        }
    }

    /// Position visible d'un repository. Dans une galaxie ouverte, sa
    /// rotation est la même que sur le GPU ; hors focus, la carte reste dans
    /// son repère statique pour préserver la lisibilité de l'Univers.
    fn displayed_repo_position(&self, id: RepoId) -> Option<[f64; 3]> {
        // Une fois entré dans un système, son repère local doit rester fixe.
        // La galaxie continue de tourner au loin, mais déplacer l'hôte sans
        // déplacer également la cible de caméra éjecterait tout le système
        // hors champ en quelques frames.
        if let Some(sys) = &self.system
            && sys.star_id == id {
                return Some(sys.center.to_array());
            }
        if let Some((anchor_id, anchor)) = self.system_anchor
            && anchor_id == id {
                return Some(anchor.to_array());
            }
        let (star, world) = self.universe.star_info(id)?;
        let community = star.community as u32;
        if self.focus.is_some_and(|f| f.community == community) {
            Some(self.universe.rotated_world(world, community, self.time))
        } else {
            Some(world)
        }
    }

    /// Picking : en vue Univers, galaxie uniquement ; en vue galaxie,
    /// repositories et planètes de cette galaxie deviennent interactifs.
    pub fn pick(&mut self, px: f32, py: f32) -> Option<PickHit> {
        let hit = self.pick_query(px, py);
        self.hovered = hit.as_ref().map(|h| h.id);
        // Sélection typée CENTRALE : le kind du hit détermine la variante —
        // un id de galaxie n'atteint JAMAIS le chemin « repository ».
        if let Some(h) = &hit {
            match h.kind {
                1 => self.apply_selection(Selection::Galaxy(h.id as u32)),
                2 => self.apply_selection(Selection::Planet(h.id)),
                _ => self.apply_selection(Selection::Repository(h.id)),
            }
        }
        (self.callbacks.on_pick)(hit.clone());
        hit
    }

    /// Annulation IMMÉDIATE du voyage en cours (Échap) : la caméra s'arrête
    /// sur place, aucun mouvement résiduel. La sélection n'est PAS touchée.
    pub fn cancel_travel(&mut self) {
        self.camera.interrupt_travel();
    }

    /// Hover sans effet de bord (pour le curseur/bulle au survol).
    pub fn hover(&self, px: f32, py: f32) -> Option<PickHit> {
        self.pick_query(px, py)
    }

    fn pick_query(&self, px: f32, py: f32) -> Option<PickHit> {
        let w = self.config.width as f32;
        let h = self.config.height as f32;
        let vp = self.camera.view_proj(w / h.max(1.0));
        // planètes du système sélectionné : cliquer une planète = sélectionner
        // le repo lié (vol vers SA propre étoile dans l'univers)
        if let Some(sys) = &self.system {
            let fov = match self.camera.mode {
                CameraMode::Atlas => self.camera.atlas.fov_y,
                CameraMode::Free => self.camera.free.fov_y,
            };
            let proj_scale = h / (2.0 * (fov / 2.0).tan());
            if let Some(hit) = self.pick_planet(sys, px, py, vp, w, h, proj_scale) {
                return Some(hit);
            }
        }
        let fov = match self.camera.mode {
            CameraMode::Atlas => self.camera.atlas.fov_y,
            CameraMode::Free => self.camera.free.fov_y,
        };
        let proj_scale = h / (2.0 * (fov / 2.0).tan());
        let hit = self.universe.pick_screen(
            px,
            py,
            self.camera.position(),
            vp,
            w,
            h,
            proj_scale,
            self.config.star_scale,
            self.focus,
            self.time,
            &self.filter_langs,
            self.filter_min_stars_log,
        );
        hit.map(|sp| PickHit {
            id: sp.id,
            name: sp.name,
            pos: sp.pos,
            screen: sp.screen,
            kind: sp.kind,
            radius: sp.radius,
        })
    }

    /// Applique une NOUVELLE SÉLECTION TYPADE — LE point d'entrée unique de
    /// la navigation côté engine (source de vérité dérivée dans Stats).
    pub fn apply_selection(&mut self, sel: Selection) {
        match sel {
            Selection::Repository(id) | Selection::Planet(id) => {
                self.selection = sel;
                self.selected = Some(id);
                self.system_want = Some(id);
                self.system_retry = 0.0; // tentative immédiate au prochain update
            }
            Selection::Universe | Selection::BlackHole => {
                self.selection = sel;
                self.selected = None;
                self.system_want = None;
                self.system_anchor = None;
                self.system = None;
                self.renderer.write_system_rings(&self.queue, &[]);
                self.renderer.write_system(
                    &self.queue,
                    &SysUniform {
                        center: [0.0; 4],
                        right: [0.0; 4],
                        up: [0.0; 4],
                        fwd: [0.0; 4],
                        params: [0.0; 4],
                        host: [0.0; 4],
                    },
                    &[],
                );
            }
            Selection::Galaxy(community) => {
                // une galaxie ne sélectionne aucun repo : le système
                // planétaire éventuel reste (le flagship visite dans
                // SA galaxie) mais la sélection typée change
                self.selection = Selection::Galaxy(community);
            }
            Selection::Cluster(id) => {
                self.selection = Selection::Cluster(id);
            }
        }
    }

    pub fn select(&mut self, id: Option<RepoId>) {
        match id {
            Some(id) => self.apply_selection(Selection::Repository(id)),
            None => self.apply_selection(Selection::Universe),
        }
    }

    // -----------------------------------------------------------------
    // Système planétaire : construction depuis les relations réelles
    // -----------------------------------------------------------------

    /// Construit le mini-système solaire d'une étoile : les relations les plus
    /// fortes (liens réels du backend) deviennent des planètes en orbite.
    fn try_build_system(&mut self, id: RepoId) {
        let Some((star, world)) = self.universe.star_info(id) else {
            return; // étoile pas encore streamée → retenter plus tard
        };
        let center = self
            .system_anchor
            .filter(|(anchor_id, _)| *anchor_id == id)
            .map(|(_, anchor)| anchor)
            .unwrap_or_else(|| DVec3::from(self.displayed_repo_position(id).unwrap_or(world)));
        let star_size = star.size.max(0.6);
        let relations = self.universe.relations_of(id);

        // plan orbital de référence : légèrement incliné, stable pour le système
        let sys_tilt = 0.34_f64;
        let n_sys = DVec3::new(sys_tilt.sin() * 0.25, 1.0, sys_tilt.cos() * 0.25).normalize();
        let refv = if n_sys.x.abs() > 0.85 {
            DVec3::Y
        } else {
            DVec3::X
        };
        let u_sys = n_sys.cross(refv).normalize();

        let mut planets = Vec::new();
        let max_weight = relations
            .iter()
            .map(|(_, weight)| *weight)
            .fold(0.0_f32, f32::max)
            .max(1e-6);
        for (idx, (rid, weight)) in relations.iter().enumerate() {
            if idx >= MAX_PLANETS || *rid == id {
                continue;
            }
            // inclinaison par planète (spirale d'angle d'or)
            let a = idx as f64 * 2.39996323;
            let n = DVec3::new(
                (n_sys.x + a.sin() * 0.16).min(1.0),
                1.0,
                (n_sys.z + a.cos() * 0.18).min(1.0),
            )
            .normalize();
            let u = n.cross(refv).normalize();
            let v = n.cross(u);

            // couleur/rayon : si l'étoile liée est chargée on prend ses données
            // réelles (couleur langage, popularité log) ; sinon neutre discret.
            let (color, pop) = match self.universe.star_info(*rid) {
                Some((rs, _)) => (rs.color, rs.size),
                None => (0xffc8ccd4, star_size * 0.6),
            };
            let h = (mix64(*rid) >> 11) as f32 / (1u64 << 53) as f32;
            let strength = (*weight / max_weight).clamp(0.0, 1.0);
            let radius = star_size * (0.16 + 0.14 * (pop / 4.0).min(1.0) + 0.06 * h);
            // Les relations fortes restent près du repo hôte ; l'index ne
            // sert qu'à garantir que les orbites ne se superposent pas.
            let orbit = star_size
                * (2.4 + idx as f32 * 0.78)
                * (1.10 - 0.20 * strength)
                * (0.96 + 0.08 * h);
            // Kepler approx : plus lointaine = plus lente (période 16→45 s)
            let speed = std::f32::consts::TAU / (16.0 + 9.0 * (idx as f32 + 1.0).sqrt());
            planets.push(SystemPlanet {
                id: *rid,
                orbit,
                radius,
                strength,
                color,
                phase0: (mix64(*rid) % 6283) as f32 / 1000.0,
                speed,
                seed: (mix64(*rid ^ 0xB5) % 65521) as f32 * 0.031,
                u: if u.length_squared() > 1e-9 { u } else { u_sys },
                v,
            });
        }
        let host_color = [
            (star.color & 255) as f32 / 255.0,
            ((star.color >> 8) & 255) as f32 / 255.0,
            ((star.color >> 16) & 255) as f32 / 255.0,
        ];
        let sys = StarSystem {
            star_id: id,
            center,
            star_size,
            host_color,
            host_seed: (mix64(id) >> 11) as f32 / (1u64 << 53) as f32,
            host_activity: star.intensity.clamp(0.0, 1.5),
            host_pulse: star.pulse,
            planets,
            age: 0.0,
        };
        // anneaux d'orbites : upload unique (statiques en repère local)
        let rings = sys.ring_verts();
        self.renderer.write_system_rings(&self.queue, &rings);
        self.system = Some(sys);
    }

    /// Tente la construction du système si les données voulues sont prêtes.
    fn update_system_state(&mut self, dt: f32) {
        // étoile sélectionnée : construit dès que chargée (streaming async)
        if let Some(id) = self.system_want {
            let built = self.system.as_ref().map(|s| s.star_id) == Some(id);
            if !built {
                self.system_retry -= dt;
                if self.system_retry <= 0.0 {
                    self.system_retry = 0.4;
                    self.try_build_system(id);
                }
                // LE SYSTÈME VIENT D'ÊTRE CONSTRUIT : recadrer le voyage en
                // cours avec les dimensions RÉELLES (orbites + rayons), pas
                // l'estimation lancée au fly_to_repo. Le cadrage s'ajuste
                // en vol, sans téléportation.
                let just_built = self.system.as_ref().map(|s| s.star_id) == Some(id);
                if just_built
                    && let Some(sys) = &self.system {
                        let extent = sys
                            .planets
                            .iter()
                            .map(|p| (p.orbit + p.radius) as f64)
                            .fold(0.0f64, f64::max);
                        if extent > 0.0 && self.camera.traveling_to(sys.center) {
                            let d = system_frame_distance(extent);
                            self.camera.adjust_travel_distance(d);
                        }
                    }
            }
        }
        // Le système planétaire reste ancré à son repository pendant
        // que la galaxie tourne. Calcul CPU unique, sans coût fragmentaire.
        let displayed_center = self
            .system
            .as_ref()
            .and_then(|sys| self.displayed_repo_position(sys.star_id))
            .map(DVec3::from);
        if let Some(sys) = &mut self.system {
            if let Some(center) = displayed_center {
                sys.center = center;
            }
            sys.age += dt;
        }
    }

    /// Upload par frame : uniform hôte (cam-relative) + instances.
    fn upload_system(&mut self) {
        let Some(sys) = &self.system else {
            return;
        };
        let cam = self.camera.position();
        let rel = sys.center - cam;
        let q = self.camera.quat;
        let right = q * glam::Vec3::X;
        let up = q * glam::Vec3::Y;
        let fwd = q * glam::Vec3::NEG_Z;
        let fade = (sys.age / 0.8).min(1.0);
        let u = SysUniform {
            center: [rel.x as f32, rel.y as f32, rel.z as f32, sys.star_size],
            right: [right.x, right.y, right.z, 0.0],
            up: [up.x, up.y, up.z, 0.0],
            fwd: [fwd.x, fwd.y, fwd.z, 0.0],
            params: [
                fade,
                sys.planets.len() as f32,
                sys.host_activity,
                sys.host_pulse,
            ],
            host: [
                sys.host_color[0],
                sys.host_color[1],
                sys.host_color[2],
                sys.host_seed,
            ],
        };
        // tri ARRIÈRE → AVANT des instances : les planètes opaques se
        // recouvrent sans depth buffer → le painter's ordre exige que la
        // plus proche soit dessinée en dernier (elle couvre les autres).
        // même formule d'orbite que le vertex shader (phase0 + speed·time).
        let mut order: Vec<(usize, f64)> = sys
            .planets
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let ang = (p.phase0 + p.speed * self.time) as f64;
                let off = (p.u * ang.cos() + p.v * ang.sin()) * p.orbit as f64;
                let d = (sys.center + off - cam).length();
                (i, d)
            })
            .collect();
        order.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        let inst: Vec<PlanetInstGpu> = order
            .iter()
            .map(|(i, _)| {
                let p = &sys.planets[*i];
                let f4 = |v: DVec3, w: f32| [v.x as f32, v.y as f32, v.z as f32, w];
                PlanetInstGpu {
                    u: f4(p.u, p.orbit),
                    v: f4(p.v, p.phase0),
                    misc: [p.speed, p.radius, p.seed, f32::from_bits(p.color)],
                }
            })
            .collect();
        self.renderer.write_system(&self.queue, &u, &inst);
        // anneaux : uniforme du slot réservé (ancre = étoile cam-relative)
        let tu = TileUniform {
            anchor: [rel.x as f32, rel.y as f32, rel.z as f32, 0.0],
            params: [fade, 0.0, 0.0, 0.0],
            _pad: [0.0; 8],
        };
        self.renderer
            .write_tile_uniform(&self.queue, SYSTEM_SLOT, &tu);
    }

    // -----------------------------------------------------------------------
    // Frame
    // -----------------------------------------------------------------------

    fn scene_size(&self) -> (u32, u32) {
        self.renderer.scene_size()
    }

    // The actual HDR/depth/bloom attachments must match shader coordinates.
    // Otherwise a quality change moves the ray-traced black hole to
    // (scale * width/2, scale * height/2) while the stars remain centered.
    fn sync_render_quality(&mut self) {
        let mut rc = self.renderer.config;
        rc.render_scale = self.config.render_scale * self.quality.tier.render_scale();
        rc.bloom = self.config.bloom && self.quality.tier.bloom();
        self.renderer.sync_config(&self.device, rc);
    }

    fn build_globals(&self, aspect: f32, scene_w: u32, scene_h: u32, dt: f32) -> GlobalsUniform {
        let vp = self.camera.view_proj(aspect);
        let inv = vp.inverse();
        let fov = match self.camera.mode {
            CameraMode::Atlas => self.camera.atlas.fov_y,
            CameraMode::Free => self.camera.free.fov_y,
        };
        let proj_scale = scene_h as f32 / (2.0 * (fov / 2.0).tan());
        GlobalsUniform {
            view_proj: vp.to_cols_array_2d(),
            inv_view_proj: inv.to_cols_array_2d(),
            time: self.time,
            dt,
            exposure: self.config.exposure,
            proj_scale,
            resolution: [scene_w as f32, scene_h as f32],
            star_scale: self.config.star_scale,
            density: self.config.density * self.quality.tier.density(),
            flags: 0,
            bloom_strength: self.config.bloom_strength,
            quality: self.quality.tier as u32 as f32,
            filter_count: self.filter_langs.len().min(64) as u32,
            min_stars_log: self.filter_min_stars_log,
            cam_pos: {
                let c = self.camera.position();
                [c.x as f32, c.y as f32, c.z as f32, 1.0]
            },
            _pad2: [0.0; 3],
            focus: match self.focus {
                // NB : communities.id COMMENCE À 0 (python = 0) — l'uniform
                // transporte donc (community + 1) : w = 0 garde son sens
                // d'« inactif ». Le shader décale de −1 pour comparer.
                Some(f) => [
                    f.center[0] as f32,
                    f.center[1] as f32,
                    f.center[2] as f32,
                    (f.community + 1) as f32,
                ],
                None => [0.0, 0.0, 0.0, 0.0],
            },
            focus_geo: match self.focus {
                Some(f) => [
                    f.center[0] as f32,
                    f.center[1] as f32,
                    f.center[2] as f32,
                    f.radius as f32,
                ],
                None => [0.0, 0.0, 0.0, 0.0],
            },
            cam_right: {
                let r = self.camera.right();
                [r.x as f32, r.y as f32, r.z as f32, 0.0]
            },
            cam_up: {
                let u = self.camera.up();
                [u.x as f32, u.y as f32, u.z as f32, 0.0]
            },
            _pad3: [0.0; 3],
            view_scale: {
                let d = match self.camera.mode {
                    CameraMode::Atlas => self.camera.atlas.distance(),
                    CameraMode::Free => self.camera.position().length(),
                };
                d.max(1.0).log10() as f32
            },
        }
    }

    /// Applique des filtres : {"languages": [ids...], "min_stars": 1000}
    pub fn set_filters_json(&mut self, json: &str) -> Result<(), EngineError> {
        #[derive(serde::Deserialize)]
        struct F {
            #[serde(default)]
            languages: Vec<u32>,
            min_stars: Option<u64>,
        }
        let f: F =
            serde_json::from_str(json).map_err(|e| EngineError::Tile(format!("filters: {e}")))?;
        self.filter_langs = f.languages;
        self.filter_min_stars_log = f
            .min_stars
            .map(|s| ((s as f64 + 1.0).log10() * 100.0) as f32)
            .unwrap_or(0.0);
        self.filters_dirty = true;
        Ok(())
    }

    /// Met à jour la caméra et la traversée LOD ; renvoie la draw list et les
    /// requêtes de tuiles à émettre.
    pub fn update(&mut self, dt: f32) -> (DrawList, Vec<NodeCode>) {
        self.time += dt;
        self.camera.update(dt, &self.input);
        // A global zoom-out must also leave the isolated galaxy / solar system.
        if self.camera.mode == CameraMode::Atlas
            && self.camera.transition.is_none()
            && self.input.wheel > 0.0
            && self.camera.atlas.distance() >= gu_camera::GLOBAL_ATLAS_DISTANCE
        {
            let had_focus = self.focus.take().is_some();
            if had_focus || !matches!(self.selection, Selection::Universe) {
                self.apply_selection(Selection::Universe);
                (self.callbacks.on_pick)(None);
            }
        }
        let cam = self.camera.position();
        let aspect = self.config.width as f32 / self.config.height.max(1) as f32;
        let vp = self.camera.view_proj(aspect);
        let frustum = Frustum::from_view_proj(vp);
        let fov = match self.camera.mode {
            CameraMode::Atlas => self.camera.atlas.fov_y,
            CameraMode::Free => self.camera.free.fov_y,
        };
        let (_, scene_h) = self.scene_size();
        let mut lod = self.config.lod.clone();
        lod.max_instances = lod.max_instances.min(self.quality.tier.max_instances());
        // horloge du streaming : timeout des requêtes en vol, backoff, mort
        self.universe.tick_streaming(dt);
        let (mut draws, requests) =
            self.universe
                .traverse(cam, &frustum, fov, scene_h as f32, &lod);
        // À l'échelle atlas le bloom donne déjà la profondeur lumineuse. Une
        // seconde passe de halo sur toutes les étoiles doublait l'overdraw et
        // transformait les galaxies lointaines en taches blanches.
        if self.camera.mode == CameraMode::Atlas && self.camera.atlas.distance() > 650_000.0 {
            draws.halo_draws.clear();
        }
        (draws, requests)
    }

    /// Écrit les uniforms de tuiles (ancre relative caméra + fondu LOD).
    fn write_tile_uniforms(&mut self, draws: &DrawList) {
        let cam = self.camera.position();
        // Dense slot masks replace repeated linear searches through draw lists.
        let mut used = [false; gu_renderer::MAX_TILE_SLOTS];
        let mut fades = [0.0f32; gu_renderer::MAX_TILE_SLOTS];
        for slot in draws
            .star_draws
            .iter()
            .map(|d| d.slot)
            .chain(draws.agg_draws.iter().map(|d| d.slot))
            .chain(draws.halo_draws.iter().map(|d| d.slot))
            .chain(draws.link_draws.iter().map(|d| d.slot))
        {
            used[slot as usize] = true;
        }
        for &(slot, fade) in &draws.slot_fades {
            fades[slot as usize] = fade;
        }
        for (code, &slot) in &self.universe.slot_of {
            if !used[slot] {
                continue;
            }
            let Some(t) = self.universe.tiles.get(code) else {
                continue;
            };
            let anchor = t.anchor;
            let node_half = t.code.half_size() as f32;
            let rel = DVec3::from(anchor) - cam;
            let fade = fades[slot];
            let tu = TileUniform {
                anchor: [rel.x as f32, rel.y as f32, rel.z as f32, node_half],
                params: [fade, 0.0, 0.0, 0.0],
                _pad: [0.0; 8],
            };
            self.renderer
                .write_tile_uniform(&self.queue, slot, &tu);
        }
        let _ = TILE_UNIFORM_ALIGN;
    }

    /// Frame complète vers la surface (wasm) ou la cible offscreen (natif).
    pub fn frame(&mut self, dt: f32) -> Stats {
        let t0 = Instant::now();
        self.sync_render_quality();
        if self.filters_dirty {
            self.renderer
                .set_filter_langs(&self.queue, &self.filter_langs);
            self.filters_dirty = false;
        }
        let (draws, requests) = self.update(dt);
        for r in &requests {
            (self.callbacks.on_region_request)(r.depth, r.code);
        }
        self.write_tile_uniforms(&draws);
        self.update_system_state(dt);
        self.upload_system();

        let aspect = self.config.width as f32 / self.config.height.max(1) as f32;
        let (scene_w, scene_h) = self.scene_size();
        let globals = self.build_globals(aspect, scene_w, scene_h, dt);

        // météores du fond : couloirs célestes animés (CPU, ~16 quaternions)
        let meteors = self.update_meteors();
        self.renderer.write_meteors(&self.queue, &meteors);

        // cible de rendu : offscreen (natif) ou swapchain (wasm)
        let mut present_tex: Option<SurfaceTexture> = None;
        let view: TextureView = if let Some(off) = &self.offscreen {
            off.view.clone()
        } else if let Some(surface) = &self.surface {
            match surface.get_current_texture() {
                CurrentSurfaceTexture::Success(tex) => {
                    present_tex = Some(tex);
                    present_tex
                        .as_ref()
                        .unwrap()
                        .texture
                        .create_view(&Default::default())
                }
                CurrentSurfaceTexture::Suboptimal(tex) => {
                    if let Some(sc) = &self.surface_config {
                        surface.configure(&self.device, sc);
                    }
                    present_tex = Some(tex);
                    present_tex
                        .as_ref()
                        .unwrap()
                        .texture
                        .create_view(&Default::default())
                }
                CurrentSurfaceTexture::Timeout | CurrentSurfaceTexture::Occluded => {
                    return self.finish_stats(dt, t0, &draws, requests.len()); // frame sautée
                }
                CurrentSurfaceTexture::Outdated | CurrentSurfaceTexture::Lost => {
                    if let Some(sc) = &self.surface_config {
                        surface.configure(&self.device, sc);
                    }
                    return self.finish_stats(dt, t0, &draws, requests.len());
                }
                CurrentSurfaceTexture::Validation => {
                    (self.callbacks.on_error)("erreur de validation surface".into());
                    return self.finish_stats(dt, t0, &draws, requests.len());
                }
            }
        } else {
            return self.finish_stats(dt, t0, &draws, requests.len());
        };

        self.renderer
            .render(&self.device, &self.queue, &view, &globals, &draws);
        if let Some(tex) = present_tex {
            self.queue.present(tex);
        }
        self.finish_stats(dt, t0, &draws, requests.len())
    }

    fn finish_stats(
        &mut self,
        dt: f32,
        t0: Instant,
        draws: &DrawList,
        _n_requests: usize,
    ) -> Stats {
        let elapsed = t0.elapsed().as_secs_f32();
        let frame_ms = elapsed * 1000.0;
        self.frame_ms_ema += (frame_ms - self.frame_ms_ema) * 0.05;
        if dt.is_finite() && dt > 1e-6 {
            // EMA of frame duration, not instantaneous FPS (biased by fast frames).
            let alpha = 1.0 - (-dt / 0.35).exp();
            let previous = 1.0 / self.fps.max(1.0);
            self.fps = 1.0 / (previous + alpha * (dt - previous));
        }
        // charge = travail CPU SEUL (indépendant du vsync : max(cpu, dt) était
        // TOUJOURS ≥ 16,67 ms sur 60 Hz → remontée impossible) ; le vsync
        // manqué (> 1,35× budget) est intégré côté contrôleur (GPU-bound).
        self.quality.update(frame_ms, dt);
        self.frame_index += 1;
        self.stats_accum += 1;

        // Update DOM labels at 30 Hz max, keeping every rendered frame independent.
        // Native callers still get a Stats value for every frame.
        if self.frame_index.is_multiple_of(2) || self.frame_index == 1 {
            let aspect = self.config.width as f32 / self.config.height.max(1) as f32;
            let vp = self.camera.view_proj(aspect);
            let label_fov = match self.camera.mode {
                CameraMode::Atlas => self.camera.atlas.fov_y,
                CameraMode::Free => self.camera.free.fov_y,
            };
            let label_proj_scale = self.config.height as f32 / (2.0 * (label_fov / 2.0).tan());
            let labels: Vec<LabelHit> = if let Some(sys) = &self.system {
                // En vue système, le graphe local remplace les labels de la
                // galaxie : repo hôte au centre, repos liés sur leurs orbites.
                let cam = self.camera.position();
                let mut local = Vec::with_capacity(sys.planets.len() + 1);
                let mut push_repo = |id: RepoId, pos: DVec3, kind: u8| {
                    let rel = (pos - cam).as_vec3();
                    let Some((x, y, _)) = gu_spatial::project(
                        rel,
                        vp,
                        self.config.width as f32,
                        self.config.height as f32,
                    ) else {
                        return;
                    };
                    let Some((star, _)) = self.universe.star_info(id) else {
                        return;
                    };
                    let name = self
                        .universe
                        .by_id
                        .get(&id)
                        .map(|(_, name)| name.clone())
                        .unwrap_or_else(|| format!("repo #{id}"));
                    local.push(LabelHit {
                        id,
                        name,
                        x,
                        y,
                        kind,
                        community: star.community as u32,
                    });
                };
                push_repo(sys.star_id, sys.center, 0);
                for planet in &sys.planets {
                    let angle = (planet.phase0 + planet.speed * self.time) as f64;
                    let pos = sys.center
                        + (planet.u * angle.cos() + planet.v * angle.sin()) * planet.orbit as f64;
                    push_repo(planet.id, pos, 2);
                }
                local
            } else {
                self.universe
                    .label_candidates(
                        self.camera.position(),
                        vp,
                        self.config.width as f32,
                        self.config.height as f32,
                        if self.focus.is_some() {
                            self.config.label_budget.min(14)
                        } else {
                            self.config.label_budget
                        },
                        label_proj_scale,
                        self.config.star_scale,
                        self.focus,
                        self.time,
                        &self.filter_langs,
                        self.filter_min_stars_log,
                        &draws.star_draws,
                    )
                    .into_iter()
                    .map(|(id, name, x, y, kind, community)| LabelHit {
                        id,
                        name,
                        x,
                        y,
                        kind,
                        community,
                    })
                    .collect()
            };
            (self.callbacks.on_labels)(labels);
        }

        let ds = self.renderer.draw_stats;
        let stats = Stats {
            fps: self.fps,
            frame_ms: self.frame_ms_ema,
            draw_calls: self.renderer.submitted_draw_calls,
            star_instances: ds.star_instances,
            agg_instances: ds.agg_instances,
            tiles_loaded: self.universe.tiles.len(),
            // requêtes en cours : en vol, en backoff ou mortes (machine d'état)
            tiles_requested: self.universe.pending.len(),
            quality: self.quality.tier as u8,
            render_scale: self.renderer.config.render_scale,
            mode: format!("{:?}", self.camera.mode).to_lowercase(),
            camera: self.camera.info().into(),
            synthetic: self
                .universe
                .meta
                .as_ref()
                .map(|m| m.source.contains("SYNTHETIC"))
                .unwrap_or(false),
            device: self.adapter_info.clone(),
            frame_index: self.frame_index,
            sel_kind: match self.selection {
                Selection::Universe => 0,
                Selection::Galaxy(_) => 1,
                Selection::Cluster(_) => 2,
                Selection::Repository(_) => 3,
                Selection::Planet(_) => 4,
                Selection::BlackHole => 5,
            },
            sel_id: match self.selection {
                Selection::Galaxy(id) | Selection::Cluster(id) => id as u64,
                Selection::Repository(id) | Selection::Planet(id) => id,
                Selection::Universe | Selection::BlackHole => 0,
            },
            focus_id: self.focus.map(|f| f.community),
            traveling: self.camera.transition.is_some(),
            view_scale: match self.camera.mode {
                CameraMode::Atlas => self.camera.atlas.distance().max(1.0).log10() as f32,
                CameraMode::Free => self.camera.position().length().max(1.0).log10() as f32,
            },
        };
        if self.stats_accum.is_multiple_of(30) {
            (self.callbacks.on_stats)(stats.clone());
        }
        stats
    }

    /// Clear des cibles HDR (à appeler après création / resize).
    pub fn clear_targets(&self) {
        self.renderer.clear_targets(&self.device, &self.queue);
    }

    /// Redimensionne (canvas / fenêtre).
    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        if let (Some(surface), Some(sc)) = (&self.surface, &mut self.surface_config) {
            sc.width = width;
            sc.height = height;
            surface.configure(&self.device, sc);
        }
        let mut rc = self.renderer.config;
        rc.width = width;
        rc.height = height;
        rc.render_scale = self.config.render_scale * self.quality.tier.render_scale();
        rc.bloom = self.config.bloom && self.quality.tier.bloom();
        self.renderer.sync_config(&self.device, rc);
        if let Some(off) = &mut self.offscreen {
            *off = Self::make_offscreen(&self.device, width, height);
        }
        self.renderer.clear_targets(&self.device, &self.queue);
    }

    /// Lecture des pixels de la cible offscreen (tests natifs uniquement).
    /// Doit être appelé après `frame()` ; bloque jusqu'à la fin du GPU.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn read_pixels(&self) -> Option<Vec<u8>> {
        let off = self.offscreen.as_ref()?;
        let (w, h) = (off.tex.width(), off.tex.height());
        let mut encoder = self
            .device
            .create_command_encoder(&CommandEncoderDescriptor {
                label: Some("readback"),
            });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &off.tex,
                mip_level: 0,
                origin: Origin3d::ZERO,
                aspect: TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &off.readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(off.bytes_per_row),
                    rows_per_image: Some(h),
                },
            },
            Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit([encoder.finish()]);
        let slice = off.readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        let _ = self.device.poll(PollType::wait_indefinitely());
        rx.recv().ok().and_then(|r| r.ok())?;
        let data = slice.get_mapped_range().ok()?;
        let bpr = off.bytes_per_row as usize;
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        for row in 0..h as usize {
            let start = row * bpr;
            out.extend_from_slice(&data[start..start + w as usize * 4]);
        }
        drop(data);
        off.readback.unmap();
        Some(out)
    }

    /// Readback asynchrone (wasm) : la cible offscreen doit exister (debug_offscreen).
    /// Sur le backend WebGPU, le device est « polled » automatiquement par le navigateur :
    /// on yield la boucle d'événements jusqu'à la complétion du map_async.
    #[cfg(target_arch = "wasm32")]
    pub async fn read_pixels_async(&self) -> Option<Vec<u8>> {
        let off = self.offscreen.as_ref()?;
        let (w, h) = (off.tex.width(), off.tex.height());
        let mut encoder = self
            .device
            .create_command_encoder(&CommandEncoderDescriptor {
                label: Some("readback"),
            });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &off.tex,
                mip_level: 0,
                origin: Origin3d::ZERO,
                aspect: TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &off.readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(off.bytes_per_row),
                    rows_per_image: Some(h),
                },
            },
            Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit([encoder.finish()]);
        let slice = off.readback.slice(..);
        let (tx, rx) = futures::channel::oneshot::channel();
        slice.map_async(MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        use futures::FutureExt;
        let mut rx = rx;
        loop {
            match (&mut rx).now_or_never() {
                Some(Ok(Ok(()))) => break,
                Some(Ok(Err(_))) | Some(Err(_)) => return None,
                None => {
                    let p = js_sys::Promise::new(&mut |resolve, _reject| {
                        let _ = web_sys::window()
                            .unwrap()
                            .set_timeout_with_callback(&resolve);
                    });
                    let _ = wasm_bindgen_futures::JsFuture::from(p).await;
                }
            }
        }
        let data = slice.get_mapped_range().ok()?;
        let bpr = off.bytes_per_row as usize;
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        for row in 0..h as usize {
            let start = row * bpr;
            out.extend_from_slice(&data[start..start + w as usize * 4]);
        }
        drop(data);
        off.readback.unmap();
        Some(out)
    }

    /// Clear uni de la cible offscreen (debug E2E) — ne marche que si debug_offscreen.
    pub fn debug_clear(&self, r: f32, g: f32, b: f32, a: f32) {
        let Some(off) = &self.offscreen else { return };
        let mut enc = self
            .device
            .create_command_encoder(&CommandEncoderDescriptor {
                label: Some("debug_clear"),
            });
        {
            let pass = enc.begin_render_pass(&RenderPassDescriptor {
                label: Some("clear"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &off.view,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Clear(wgpu::Color {
                            r: r as f64,
                            g: g as f64,
                            b: b as f64,
                            a: a as f64,
                        }),
                        store: StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            drop(pass);
        }
        self.queue.submit([enc.finish()]);
    }

    pub fn stats(&self) -> Stats {
        let ds = self.renderer.draw_stats;
        Stats {
            fps: self.fps,
            frame_ms: self.frame_ms_ema,
            draw_calls: self.renderer.submitted_draw_calls,
            star_instances: ds.star_instances,
            agg_instances: ds.agg_instances,
            tiles_loaded: self.universe.tiles.len(),
            tiles_requested: self.universe.pending.len(),
            quality: self.quality.tier as u8,
            render_scale: self.renderer.config.render_scale,
            mode: format!("{:?}", self.camera.mode).to_lowercase(),
            camera: self.camera.info().into(),
            synthetic: self
                .universe
                .meta
                .as_ref()
                .map(|m| m.source.contains("SYNTHETIC"))
                .unwrap_or(false),
            device: self.adapter_info.clone(),
            frame_index: self.frame_index,
            view_scale: match self.camera.mode {
                CameraMode::Atlas => self.camera.atlas.distance().max(1.0).log10() as f32,
                CameraMode::Free => self.camera.position().length().max(1.0).log10() as f32,
            },
            sel_kind: match self.selection {
                Selection::Universe => 0,
                Selection::Galaxy(_) => 1,
                Selection::Cluster(_) => 2,
                Selection::Repository(_) => 3,
                Selection::Planet(_) => 4,
                Selection::BlackHole => 5,
            },
            sel_id: match self.selection {
                Selection::Galaxy(id) | Selection::Cluster(id) => id as u64,
                Selection::Repository(id) | Selection::Planet(id) => id,
                Selection::Universe | Selection::BlackHole => 0,
            },
            focus_id: self.focus.map(|f| f.community),
            traveling: self.camera.transition.is_some(),
        }
    }
}

/// Distance caméra-cible cadrant `extent` (demi-taille du contenu à voir)
/// verticalement avec une marge pour les panneaux latéraux de l'UI.
/// fov_y atlas = 55° : d = extent / tan(fov/2) × 1.25 (marge panneaux + respiration).
fn system_frame_distance(extent: f64) -> f64 {
    let fov = 55f64.to_radians();
    extent * 1.25 / (fov / 2.0).tan()
}

// ---------------------------------------------------------------------------
// Tests headless natifs (lavapipe) : le moteur rend réellement des frames.
// ---------------------------------------------------------------------------

#[cfg(all(test, not(target_arch = "wasm32")))]
mod headless_tests {
    use super::*;

    fn lavapipe() -> bool {
        std::path::Path::new("/usr/share/vulkan/icd.d/lvp_icd.x86_64.json").exists()
    }

    #[test]
    fn headless_render_produces_pixels() {
        if !lavapipe() {
            eprintln!("lavapipe absent : test ignoré");
            return;
        }
        unsafe {
            std::env::set_var(
                "VK_ICD_FILENAMES",
                "/usr/share/vulkan/icd.d/lvp_icd.x86_64.json",
            );
        }
        pollster::block_on(async {
            let mut engine = Engine::new_headless(320, 180, EngineConfig::default())
                .await
                .expect("moteur headless");
            engine.load_synthetic(5000, 42);
            // quelques frames pour laisser la caméra / le LOD se stabiliser
            let mut stats = Stats {
                fps: 0.0,
                frame_ms: 0.0,
                draw_calls: 0,
                star_instances: 0,
                agg_instances: 0,
                tiles_loaded: 0,
                tiles_requested: 0,
                quality: 0,
                render_scale: 0.0,
                mode: String::new(),
                camera: CameraInfoJson {
                    mode: String::new(),
                    pos: [0.0; 3],
                    target: [0.0; 3],
                    distance: 0.0,
                    speed: 0.0,
                    transitioning: false,
                },
                synthetic: true,
                device: String::new(),
                frame_index: 0,
                sel_kind: 0,
                sel_id: 0,
                focus_id: None,
                traveling: false,
                view_scale: 0.0,
            };
            for _ in 0..5 {
                stats = engine.frame(1.0 / 60.0);
            }
            assert!(stats.tiles_loaded > 0, "tuiles chargées");
            assert!(
                stats.star_instances + stats.agg_instances > 0,
                "instances dessinées: {:?}",
                stats
            );
            let pixels = engine.read_pixels().expect("readback");
            // la scène ne doit pas être noire : compte les pixels lumineux
            let lum = pixels
                .chunks(4)
                .filter(|p| p[0] > 8 || p[1] > 8 || p[2] > 8)
                .count();
            let total = pixels.len() / 4;
            eprintln!(
                "stats: draws={} stars={} aggs={} tiles={} | pixels lumineux {lum}/{total} ({:.1}%)",
                stats.draw_calls,
                stats.star_instances,
                stats.agg_instances,
                stats.tiles_loaded,
                100.0 * lum as f32 / total as f32
            );
            assert!(
                lum > total / 100,
                "au moins 1% de pixels lumineux (lum={lum}, total={total})"
            );
        });
    }

    #[test]
    fn adaptive_resolution_preserves_black_hole_projection_and_full_output() {
        if !lavapipe() {
            return;
        }
        unsafe {
            std::env::set_var(
                "VK_ICD_FILENAMES",
                "/usr/share/vulkan/icd.d/lvp_icd.x86_64.json",
            );
        }
        pollster::block_on(async {
            let config = EngineConfig {
                auto_quality: false,
                debug_stage: 1,
                ..EngineConfig::default()
            };
            let mut e = Engine::new_headless(640, 360, config).await.unwrap();
            for tier in [
                QualityTier::High,
                QualityTier::Low,
                QualityTier::Medium,
                QualityTier::Ultra,
                QualityTier::Low,
                QualityTier::High,
            ] {
                e.quality.tier = tier;
                e.frame(1.0 / 60.0);
                let (w, h) = e.renderer.scene_size();
                assert_eq!(
                    (w, h),
                    (
                        (640.0 * tier.render_scale()) as u32,
                        (360.0 * tier.render_scale()) as u32
                    )
                );
                let g = e.build_globals(640.0 / 360.0, w, h, 1.0 / 60.0);
                assert_eq!(g.resolution, [w as f32, h as f32]);
                let stride = (w * 8).div_ceil(256) * 256;
                let buf = e.device.create_buffer(&BufferDescriptor {
                    label: Some("black-hole-shadow-regression"),
                    size: stride as u64 * h as u64,
                    usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                let mut enc = e
                    .device
                    .create_command_encoder(&CommandEncoderDescriptor::default());
                e.renderer
                    .readback_scene(&e.device, &e.queue, &mut enc, &buf, w, h);
                e.queue.submit([enc.finish()]);
                let slice = buf.slice(..);
                let (tx, rx) = std::sync::mpsc::channel();
                slice.map_async(MapMode::Read, move |r| {
                    let _ = tx.send(r);
                });
                let _ = e.device.poll(PollType::wait_indefinitely());
                rx.recv().unwrap().unwrap();
                let data = slice.get_mapped_range().unwrap();
                let (mut sx, mut sy, mut count) = (0.0f64, 0.0f64, 0.0f64);
                for y in 0..h {
                    for x in 0..w {
                        let i = (y * stride + x * 8 + 6) as usize;
                        // Half-float alpha is exactly zero in the capture shadow.
                        if data[i] == 0 && data[i + 1] == 0 {
                            sx += x as f64 + 0.5;
                            sy += y as f64 + 0.5;
                            count += 1.0;
                        }
                    }
                }
                assert!(count > 50.0, "no black-hole shadow at {tier:?}");
                assert!(
                    (sx / count - w as f64 / 2.0).abs() < 2.0,
                    "shadow x at {tier:?}"
                );
                assert!(
                    (sy / count - h as f64 / 2.0).abs() < 2.0,
                    "shadow y at {tier:?}"
                );
                drop(data);
                buf.unmap();
                assert_eq!(e.read_pixels().unwrap().len(), 640 * 360 * 4);
            }
        });
    }

    #[test]
    fn headless_planetary_system_builds_and_renders() {
        if !lavapipe() {
            return;
        }
        unsafe {
            std::env::set_var(
                "VK_ICD_FILENAMES",
                "/usr/share/vulkan/icd.d/lvp_icd.x86_64.json",
            );
        }
        pollster::block_on(async {
            let mut engine = Engine::new_headless(320, 180, EngineConfig::default())
                .await
                .unwrap();
            engine.load_synthetic(4000, 7);
            engine.frame(1.0 / 60.0);
            // sélectionne une étoile chargée AVEC des relations : le système
            // doit se construire à partir des liens synthétiques (2 voisins).
            let id = *engine
                .universe
                .by_id
                .keys()
                .find(|id| !engine.universe.relations_of(**id).is_empty())
                .expect("étoile liée dans les tuiles synthétiques");
            let (host_star, _) = engine.universe.star_info(id).expect("repo hôte");
            engine.select(Some(id));
            // frame() pilote la construction du système (streaming interne)
            let _ = engine.frame(1.0 / 60.0);
            let n = engine.system.as_ref().map(|s| s.planets.len()).unwrap_or(0);
            assert!(
                n > 0,
                "le système planétaire doit avoir des planètes (relations)"
            );
            eprintln!("système: {n} planètes autour de {id}");
            // rend des frames : les planètes orbitent (positions GPU animées)
            for _ in 0..3 {
                let stats = engine.frame(1.0 / 60.0);
                assert!(
                    stats.star_instances + stats.agg_instances > 0,
                    "rendu vivant"
                );
            }
            // le picking planète marche : vérifie chaque position écran des planètes
            let sys = engine.system.as_ref().unwrap();
            assert_eq!(sys.star_id, id, "l'étoile hôte est la sélection");
            let expected_host_color = [
                (host_star.color & 255) as f32 / 255.0,
                ((host_star.color >> 8) & 255) as f32 / 255.0,
                ((host_star.color >> 16) & 255) as f32 / 255.0,
            ];
            assert_eq!(
                sys.host_color, expected_host_color,
                "le centre conserve la couleur de langage du repo sélectionné"
            );
            assert!(
                sys.planets.iter().all(|p| p.orbit > 0.0
                    && p.radius > 0.0
                    && p.strength > 0.0
                    && p.strength <= 1.0),
                "orbites, rayons et forces de relation valides"
            );
        });
    }

    #[test]
    fn focused_planetary_system_stays_anchored_after_galaxy_rotation() {
        if !lavapipe() {
            return;
        }
        unsafe {
            std::env::set_var(
                "VK_ICD_FILENAMES",
                "/usr/share/vulkan/icd.d/lvp_icd.x86_64.json",
            );
        }
        pollster::block_on(async {
            let mut engine = Engine::new_headless(320, 180, EngineConfig::default())
                .await
                .unwrap();
            engine.load_synthetic(4000, 7);
            engine.frame(1.0 / 60.0);

            let id = *engine
                .universe
                .by_id
                .keys()
                .find(|id| !engine.universe.relations_of(**id).is_empty())
                .expect("linked repository");
            let (star, _) = engine.universe.star_info(id).expect("repository star");
            let galaxy = engine
                .universe
                .galaxies
                .iter()
                .find(|g| g.id == star.community as u32)
                .cloned()
                .expect("repository galaxy");

            engine.fly_to_galaxy(galaxy.id, galaxy.centroid, galaxy.radius);
            for _ in 0..210 {
                engine.frame(1.0 / 60.0);
            }
            assert!(engine.fly_to_repo(id));
            engine.frame(1.0 / 60.0);
            let anchored = engine.system.as_ref().expect("built system").center;

            for _ in 0..300 {
                engine.frame(1.0 / 60.0);
            }
            let current = engine.system.as_ref().expect("persistent system").center;
            assert!(
                current.distance(anchored) < 1e-6,
                "solar system drifted by {} world units",
                current.distance(anchored)
            );
        });
    }

    #[test]
    fn headless_pick_finds_star() {
        if !lavapipe() {
            return;
        }
        unsafe {
            std::env::set_var(
                "VK_ICD_FILENAMES",
                "/usr/share/vulkan/icd.d/lvp_icd.x86_64.json",
            );
        }
        pollster::block_on(async {
            let mut engine = Engine::new_headless(320, 180, EngineConfig::default())
                .await
                .unwrap();
            engine.load_synthetic(3000, 7);
            engine.frame(1.0 / 60.0);
            // vise le centre de l'écran
            let hit = engine.pick(160.0, 90.0);
            eprintln!("pick centre: {:?}", hit.as_ref().map(|h| &h.name));
            // le picking doit retourner quelque chose ou None proprement (pas de panic)
            if let Some(h) = &hit {
                assert!(engine.universe.by_id.contains_key(&h.id));
            }
        });
    }

    /// Miroir CPU de la convention de normales de planets.wgsl :
    /// `fwd = quat·(−Z)` pointe VERS l'intérieur de la scène.
    /// L'hémisphère visible de la planète pointe VERS la caméra (`−fwd`),
    /// donc `n = bl.x·right + bl.y·up − z·fwd`.
    #[test]
    fn planet_normal_convention() {
        use glam::{Quat, Vec3};
        let q = Quat::IDENTITY;
        let right = q * Vec3::X;
        let up = q * Vec3::Y;
        let fwd = q * Vec3::NEG_Z; // (0, 0, -1), vers l'intérieur de la scène

        let star = Vec3::new(0.0, 0.0, -10.0);
        let bl = Vec3::new(0.0, 0.0, 1.0); // centre du disque (z = 1)
        let n = bl.x * right + bl.y * up - bl.z * fwd; // -z * fwd = (0, 0, +1) vers la caméra
        assert!(
            n.z > 0.0,
            "la face visible doit pointer vers la caméra (+Z)"
        );

        // Cas 1 : planète DERRIÈRE l'étoile (étoile entre caméra et planète) → face JOUR visible
        let ppos_behind = Vec3::new(0.0, 0.0, -12.0);
        let l_behind = (star - ppos_behind).normalize(); // (0, 0, +1)
        assert!(
            n.dot(l_behind) > 0.99,
            "planète derrière l'étoile : face jour visible, dot = {}",
            n.dot(l_behind)
        );

        // Cas 2 : planète DEVANT l'étoile (entre caméra et étoile) → face NUIT visible
        let ppos_front = Vec3::new(0.0, 0.0, -8.0);
        let l_front = (star - ppos_front).normalize(); // (0, 0, -1)
        assert!(
            n.dot(l_front) < -0.99,
            "planète devant l'étoile : face nuit visible, dot = {}",
            n.dot(l_front)
        );

        // Cas 3 : planète latérale (étoile à gauche écran) : limbe gauche éclairé, droit nuit
        let ppos2 = Vec3::new(3.0, 0.0, -10.0);
        let l2 = (star - ppos2).normalize(); // (-1, 0, 0)
        let left = Vec3::new(-1.0, 0.0, 0.0) * right;
        let right_limb = Vec3::new(1.0, 0.0, 0.0) * right;
        assert!(left.dot(l2) > 0.9, "le limbe côté étoile est éclairé");
        assert!(right_limb.dot(l2) < -0.9, "le limbe opposé est nuit");
    }
}
