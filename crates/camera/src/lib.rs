//! # gu-camera
//!
//! Deux modes de navigation complémentaires :
//! - **Atlas** : caméra orbitale autour d'une cible (galaxie → amas → étoile),
//!   zoom logarithmique progressif ;
//! - **Exploration libre** : caméra 6DOF (WASD/ZQSD, souris, accélération
//!   progressive, décélération fluide, vitesse réglable).
//!
//! Toutes les positions sont en **f64** ; seules les positions relatives à la
//! caméra passent en f32 pour le GPU. Les transitions conservent position et
//! orientation. Un voyage cinématique (`fly_to`) anime la caméra vers une cible.

use glam::{DVec3, Mat4, Quat, Vec3, Vec4};
use gu_spatial::Ray;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum CameraMode {
    Atlas,
    Free,
}

/// Entrées de contrôle normalisées, fournies par la couche UI chaque frame.
#[derive(Debug, Clone, Copy, Default)]
pub struct InputState {
    /// -1..1 : avancer (W) / reculer (S)
    pub move_fwd: f32,
    /// -1..1 : droite (D) / gauche (Q ou A selon AZERTY — géré côté UI)
    pub move_strafe: f32,
    /// -1..1 : monter / descendre
    pub move_up: f32,
    /// deltas de souris (pixels) pour la rotation de la vue
    pub look_dx: f32,
    pub look_dy: f32,
    /// boost (Maj)
    pub boost: bool,
    /// molette : ajuste la vitesse max (mode libre) ou le zoom (mode atlas)
    pub wheel: f32,
    /// panoramique (mode atlas, drag secondaire)
    pub pan_dx: f32,
    pub pan_dy: f32,
}

/// Distance d'accueil : limite maximale du zoom atlas. Le premier écran cadre
/// ainsi toute la coquille galactique et laisse immédiatement apparaître la
/// structure globale de l'univers, sans demander un scroll à l'utilisateur.
pub const HOME_DISTANCE: f64 = gu_spatial::UNIVERSE_HALF_EXTENT * 2.0;
/// Beyond this orbit radius a zoom-out is an explicit return to the global atlas.
pub const GLOBAL_ATLAS_DISTANCE: f64 = 2.0e6;
const GLOBAL_BLEND_START: f64 = 1.0e6;

/// État de la caméra orbitale (mode Atlas).
#[derive(Debug, Clone, Copy)]
pub struct AtlasState {
    pub target: DVec3,
    pub yaw: f64,
    pub pitch: f64,
    /// distance caméra-cible stockée en log pour un zoom fluide multi-échelle
    pub log_dist: f64,
    pub fov_y: f32,
}

impl Default for AtlasState {
    fn default() -> Self {
        Self {
            target: DVec3::ZERO,
            yaw: 0.6,
            pitch: 0.35,
            log_dist: (HOME_DISTANCE).ln(),
            fov_y: 55f32.to_radians(),
        }
    }
}

impl AtlasState {
    pub fn distance(&self) -> f64 {
        self.log_dist.exp()
    }
    pub fn set_distance(&mut self, d: f64) {
        self.log_dist = d.clamp(0.5, gu_spatial::UNIVERSE_HALF_EXTENT * 2.0).ln();
    }
    pub fn direction(&self) -> DVec3 {
        dir_from_yaw_pitch(self.yaw, self.pitch)
    }
    pub fn position(&self) -> DVec3 {
        // la caméra est derrière la cible et la regarde : pos = cible - forward * dist
        self.target - self.direction() * self.distance()
    }
}

/// État de la caméra libre (mode Exploration).
#[derive(Debug, Clone, Copy)]
pub struct FreeState {
    pub pos: DVec3,
    pub yaw: f64,
    pub pitch: f64,
    pub vel: DVec3,
    /// niveau de vitesse (molette) ; vitesse max = 60 * 5^niveau
    pub speed_level: f64,
    pub fov_y: f32,
}

impl Default for FreeState {
    fn default() -> Self {
        Self {
            pos: DVec3::new(0.0, 0.0, 2.4e6),
            yaw: 0.6,
            pitch: 0.35,
            vel: DVec3::ZERO,
            speed_level: 3.0,
            fov_y: 65f32.to_radians(),
        }
    }
}

impl FreeState {
    pub fn max_speed(&self) -> f64 {
        60.0 * 5f64.powf(self.speed_level)
    }
    pub fn direction(&self) -> DVec3 {
        dir_from_yaw_pitch(self.yaw, self.pitch)
    }
}

/// Direction unitaire depuis yaw/pitch (convention caméra : yaw=0 → -Z).
pub fn dir_from_yaw_pitch(yaw: f64, pitch: f64) -> DVec3 {
    let (sy, cy) = yaw.sin_cos();
    let (sp, cp) = pitch.sin_cos();
    DVec3::new(-cp * sy, sp, -cp * cy)
}

/// Quaternion d'orientation depuis yaw/pitch.
pub fn orientation_quat(yaw: f64, pitch: f64) -> Quat {
    Quat::from_rotation_y(yaw as f32) * Quat::from_rotation_x(pitch as f32)
}

/// Transition animée entre deux états de caméra (changement de mode ou fly_to).
#[derive(Debug, Clone, Copy)]
pub struct Transition {
    pub t: f64,
    pub duration: f64,
    pub from_pos: DVec3,
    pub from_quat: Quat,
    pub from_target: DVec3,
    pub from_log_dist: f64,
    pub to_pos: DVec3,
    pub to_quat: Quat,
    pub to_target: DVec3,
    pub to_log_dist: f64,
    pub to_mode: CameraMode,
    /// double bosse pour un départ/arrivée doux
    pub kind: TransitionKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransitionKind {
    ModeSwitch,
    FlyTo,
}

fn smootherstep(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

/// Zeugma : caméra unifiée.
#[derive(Debug, Clone)]
pub struct CameraRig {
    pub mode: CameraMode,
    pub atlas: AtlasState,
    pub free: FreeState,
    pub transition: Option<Transition>,
    /// position/orientation effectifs (interpolés pendant une transition)
    pos: DVec3,
    pub quat: Quat,
}

impl Default for CameraRig {
    fn default() -> Self {
        let atlas = AtlasState::default();
        let free = FreeState::default();
        let pos = atlas.position();
        let quat = orientation_quat(atlas.yaw, atlas.pitch);
        Self {
            mode: CameraMode::Atlas,
            atlas,
            free,
            transition: None,
            pos,
            quat,
        }
    }
}

impl CameraRig {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn position(&self) -> DVec3 {
        self.pos
    }

    pub fn forward(&self) -> DVec3 {
        let f = self.quat * Vec3::NEG_Z;
        DVec3::new(f.x as f64, f.y as f64, f.z as f64)
    }

    pub fn right(&self) -> DVec3 {
        let r = self.quat * Vec3::X;
        DVec3::new(r.x as f64, r.y as f64, r.z as f64)
    }

    pub fn up(&self) -> DVec3 {
        let u = self.quat * Vec3::Y;
        DVec3::new(u.x as f64, u.y as f64, u.z as f64)
    }

    /// Matrice de vue **sans translation** (la caméra est à l'origine en espace vue ;
    /// les positions envoyées au GPU sont déjà relatives à la caméra).
    pub fn view_matrix(&self) -> Mat4 {
        let f = self.forward().as_vec3();
        // glam 0.34 : constructeurs dans glam::camera::rh (convention RH, Y-up)
        glam::camera::rh::view::look_at_mat4(Vec3::ZERO, f, Vec3::Y)
    }

    pub fn projection(&self, aspect: f32) -> Mat4 {
        let fov = match self.mode {
            CameraMode::Atlas => self.atlas.fov_y,
            CameraMode::Free => self.free.fov_y,
        };
        // convention WebGPU/DirectX : Z dans [0,1], Y-up
        glam::camera::rh::proj::directx::perspective(fov, aspect, 0.05, 1.0e8)
    }

    pub fn view_proj(&self, aspect: f32) -> Mat4 {
        self.projection(aspect) * self.view_matrix()
    }

    /// Rayon monde depuis un pixel écran (pour le picking).
    pub fn picking_ray(&self, px: f32, py: f32, width: f32, height: f32) -> Ray {
        let aspect = width / height.max(1.0);
        let vp = self.view_proj(aspect);
        let inv = vp.inverse();
        let ndc_x = 2.0 * px / width.max(1.0) - 1.0;
        let ndc_y = 1.0 - 2.0 * py / height.max(1.0);
        // convention WebGPU/DirectX : Z NDC dans [0, 1]
        let a = inv * Vec4::new(ndc_x, ndc_y, 0.0, 1.0);
        let b = inv * Vec4::new(ndc_x, ndc_y, 0.5, 1.0);
        let a = a / a.w.max(1e-12);
        let b = b / b.w.max(1e-12);
        // a et b sont déjà exprimés en coordonnées relatives caméra (monde - pos)
        let dir_rel = (b - a).truncate().normalize();
        Ray::new(
            self.pos,
            DVec3::new(dir_rel.x as f64, dir_rel.y as f64, dir_rel.z as f64),
        )
    }

    /// Bascule de mode en conservant position et orientation.
    pub fn set_mode(&mut self, mode: CameraMode) {
        if mode == self.mode && self.transition.is_none() {
            return;
        }
        let from_pos = self.pos;
        let from_quat = self.quat;
        // prépare l'état cible du nouveau mode à partir de l'état courant
        match mode {
            CameraMode::Atlas => {
                // la cible devient le point visé devant la caméra
                let tgt = self.pos + self.forward() * 1000.0;
                let dist = 1000.0f64;
                let (yaw, pitch) = quat_to_yaw_pitch(from_quat);
                self.atlas.target = tgt;
                self.atlas.yaw = yaw;
                self.atlas.pitch = pitch;
                self.atlas.set_distance(dist);
                self.mode = CameraMode::Atlas;
                self.transition = Some(Transition {
                    t: 0.0,
                    duration: 1.1,
                    from_pos,
                    from_quat,
                    from_target: tgt,
                    from_log_dist: dist.ln(),
                    to_pos: self.atlas.position(),
                    to_quat: orientation_quat(yaw, pitch),
                    to_target: tgt,
                    to_log_dist: self.atlas.log_dist,
                    to_mode: mode,
                    kind: TransitionKind::ModeSwitch,
                });
            }
            CameraMode::Free => {
                let (yaw, pitch) = quat_to_yaw_pitch(from_quat);
                self.free.pos = from_pos;
                self.free.yaw = yaw;
                self.free.pitch = pitch;
                self.free.vel = DVec3::ZERO;
                self.mode = CameraMode::Free;
                // en mode libre la position ne change pas : transition d'orientation seule
                self.transition = Some(Transition {
                    t: 0.0,
                    duration: 0.9,
                    from_pos,
                    from_quat,
                    from_target: from_pos + self.forward() * 1000.0,
                    from_log_dist: 0.0,
                    to_pos: from_pos,
                    to_quat: orientation_quat(yaw, pitch),
                    to_target: from_pos + self.forward() * 1000.0,
                    to_log_dist: 0.0,
                    to_mode: mode,
                    kind: TransitionKind::ModeSwitch,
                });
            }
        }
    }

    /// Annulation IMMÉDIATE du voyage en cours (Échap ou interaction
    /// utilisateur) : la caméra reste où elle est, orientation conservée,
    /// aucune téléportation ni mouvement résiduel.
    pub fn interrupt_travel(&mut self) {
        if self.transition.take().is_some() {
            match self.mode {
                CameraMode::Atlas => {
                    // self.atlas.target et self.atlas.log_dist sont déjà
                    // synchronisés à chaque frame de transition ; on garantit
                    // l'alignement exact avec self.pos.
                    let d = self.atlas.distance();
                    let (yaw, pitch) = quat_to_yaw_pitch(self.quat);
                    self.atlas.yaw = yaw;
                    self.atlas.pitch = pitch;
                    self.atlas.target = self.pos + self.atlas.direction() * d;
                }
                CameraMode::Free => {
                    let (yaw, pitch) = quat_to_yaw_pitch(self.quat);
                    self.free.yaw = yaw;
                    self.free.pitch = pitch;
                    self.free.pos = self.pos;
                    self.free.vel = DVec3::ZERO;
                }
            }
        }
    }

    /// Cible d'arrivée du voyage en cours (None si aucune transition).
    pub fn travel_target(&self) -> Option<DVec3> {
        self.transition.as_ref().map(|t| t.to_target)
    }

    /// TRUE si un voyage FlyTo ACTIF vise cette position (à 1e-6 près).
    pub fn traveling_to(&self, p: DVec3) -> bool {
        self.transition
            .as_ref()
            .map(|t| matches!(t.kind, TransitionKind::FlyTo) && (t.to_target - p).length() < 1e-6)
            .unwrap_or(false)
    }

    /// Recale la DISTANCE d'arrivée d'un voyage FlyTo en cours sans toucher à
    /// sa cible ni son orientation. Utilisé quand les dimensions réelles de la
    /// destination (p.ex. le système planétaire d'un repo) deviennent
    /// connues APRÈS le lancement du voyage : le cadrage final s'ajuste
    /// fluidement pendant l'approche, sans téléportation.
    pub fn adjust_travel_distance(&mut self, dist: f64) {
        if let Some(tr) = &mut self.transition {
            if !matches!(tr.kind, TransitionKind::FlyTo) {
                return;
            }
            let d = dist.clamp(0.5, gu_spatial::UNIVERSE_HALF_EXTENT * 2.0);
            tr.to_log_dist = d.ln();
            let dir = {
                let f = tr.to_quat * Vec3::NEG_Z;
                DVec3::new(f.x as f64, f.y as f64, f.z as f64)
            };
            tr.to_pos = tr.to_target - dir * d;
        }
    }

    /// Oriente la caméra d'accueil sans transition (angle libre du rig) :
    /// appelé une fois au chargement des galaxies pour dégager l'axe de visée
    /// du trou noir central (aucune galaxie brillante devant l'ombre).
    pub fn set_home_orientation(&mut self, yaw: f64, pitch: f64) {
        self.atlas.yaw = yaw;
        self.atlas.pitch = pitch;
        self.atlas.target = DVec3::ZERO;
        self.quat = orientation_quat(yaw, pitch);
        self.pos = self.atlas.position();
    }

    /// TRUE si le rig est encore en état d'accueil vierge (aucune transition,
    /// cible origine, distance par défaut) — seule situation où l'orientation
    /// d'accueil peut être recalculée sans téléporter l'utilisateur.
    pub fn is_pristine_home(&self) -> bool {
        self.transition.is_none()
            && self.mode == CameraMode::Atlas
            && self.atlas.target.abs_diff_eq(DVec3::ZERO, 1e-6)
            && (self.atlas.log_dist - (HOME_DISTANCE).ln()).abs() < 1e-6
            && (self.pos - self.atlas.position()).length() < 1e-6
    }

    /// Voyage cinématique vers `target` (mode Atlas : orbite autour à `approach_dist`).
    pub fn fly_to(&mut self, target: DVec3, approach_dist: f64) {
        let dur =
            (0.9 + (self.pos.distance(target).max(1.0)).log10().max(0.0) * 0.35).clamp(1.0, 3.2);
        let to_quat = {
            let delta = target - self.pos;
            let dir = if delta.length_squared() > 1e-12 {
                delta.normalize()
            } else {
                self.forward()
            };
            let (yaw, pitch) = dir_to_yaw_pitch(dir);
            orientation_quat(yaw, pitch)
        };
        match self.mode {
            CameraMode::Atlas => {
                let to_log_dist = approach_dist
                    .clamp(0.5, gu_spatial::UNIVERSE_HALF_EXTENT * 2.0)
                    .ln();
                let to_pos = target - self.atlas.direction() * to_log_dist.exp();
                self.transition = Some(Transition {
                    t: 0.0,
                    duration: dur,
                    from_pos: self.pos,
                    from_quat: self.quat,
                    from_target: self.atlas.target,
                    from_log_dist: self.atlas.log_dist,
                    to_pos,
                    to_quat: self.quat,
                    to_target: target,
                    to_log_dist,
                    to_mode: self.mode,
                    kind: TransitionKind::FlyTo,
                });
            }
            CameraMode::Free => {
                self.free.pos = self.pos;
                self.free.vel = DVec3::ZERO;
                self.transition = Some(Transition {
                    t: 0.0,
                    duration: dur,
                    from_pos: self.pos,
                    from_quat: self.quat,
                    from_target: self.pos + self.forward() * 1000.0,
                    from_log_dist: 0.0,
                    to_pos: target - (to_quat * Vec3::NEG_Z).as_dvec3() * approach_dist.max(0.5),
                    to_quat,
                    to_target: target,
                    to_log_dist: 0.0,
                    to_mode: self.mode,
                    kind: TransitionKind::FlyTo,
                });
            }
        }
    }

    /// Voyage Atlas avec angle d'arrivée explicite. Sert aux objets plans
    /// (galaxies) pour éviter une arrivée aléatoire exactement par la tranche.
    /// En mode libre, conserve le comportement de `fly_to`.
    pub fn fly_to_oriented(&mut self, target: DVec3, approach_dist: f64, view_direction: DVec3) {
        if self.mode != CameraMode::Atlas || view_direction.length_squared() < 1e-12 {
            self.fly_to(target, approach_dist);
            return;
        }
        let direction = view_direction.normalize();
        let (yaw, pitch) = dir_to_yaw_pitch(direction);
        let to_quat = orientation_quat(yaw, pitch);
        let distance = approach_dist.clamp(0.5, gu_spatial::UNIVERSE_HALF_EXTENT * 2.0);
        let duration =
            (0.9 + self.pos.distance(target).max(1.0).log10().max(0.0) * 0.35).clamp(1.0, 3.2);
        self.transition = Some(Transition {
            t: 0.0,
            duration,
            from_pos: self.pos,
            from_quat: self.quat,
            from_target: self.atlas.target,
            from_log_dist: self.atlas.log_dist,
            to_pos: target - direction * distance,
            to_quat,
            to_target: target,
            to_log_dist: distance.ln(),
            to_mode: self.mode,
            kind: TransitionKind::FlyTo,
        });
    }

    /// Avance la simulation caméra. `dt` en secondes.
    pub fn update(&mut self, dt: f32, input: &InputState) {
        let dt = dt as f64;
        if dt <= 0.0 {
            return;
        }
        // Any deliberate camera input cancels a flight before processing it.
        if self.transition.is_some()
            && (input.wheel != 0.0
                || input.look_dx != 0.0
                || input.look_dy != 0.0
                || input.pan_dx != 0.0
                || input.pan_dy != 0.0
                || (self.mode == CameraMode::Free
                    && (input.move_fwd != 0.0 || input.move_strafe != 0.0 || input.move_up != 0.0)))
        {
            self.interrupt_travel();
        }
        // 1. transition en cours
        if let Some(tr) = &mut self.transition {
            tr.t += dt;
            let k = smootherstep(tr.t / tr.duration);
            self.quat = tr.from_quat.slerp(tr.to_quat, k as f32).normalize();
            if self.mode == CameraMode::Atlas && tr.kind == TransitionKind::FlyTo {
                // Interpolation logarithmique de la distance + linéaire de la cible :
                // approche douce à travers 5 ordres de grandeur sans téléportation.
                self.atlas.target = tr.from_target.lerp(tr.to_target, k);
                self.atlas.log_dist = tr.from_log_dist + (tr.to_log_dist - tr.from_log_dist) * k;
                let (yaw, pitch) = quat_to_yaw_pitch(self.quat);
                self.atlas.yaw = yaw;
                self.atlas.pitch = pitch;
                self.pos = self.atlas.position();
            } else {
                self.pos = tr.from_pos.lerp(tr.to_pos, k);
                if self.mode == CameraMode::Atlas {
                    self.atlas.target = tr.from_target.lerp(tr.to_target, k);
                    self.atlas.log_dist =
                        tr.from_log_dist + (tr.to_log_dist - tr.from_log_dist) * k;
                }
            }
            if tr.t >= tr.duration {
                self.pos = tr.to_pos;
                self.quat = tr.to_quat;
                if self.mode == CameraMode::Atlas {
                    self.atlas.target = tr.to_target;
                    self.atlas.log_dist = tr.to_log_dist;
                    let (yaw, pitch) = quat_to_yaw_pitch(tr.to_quat);
                    self.atlas.yaw = yaw;
                    self.atlas.pitch = pitch;
                } else {
                    self.free.pos = tr.to_pos;
                    let (yaw, pitch) = quat_to_yaw_pitch(tr.to_quat);
                    self.free.yaw = yaw;
                    self.free.pitch = pitch;
                }
                let mode = tr.to_mode;
                self.transition = None;
                self.mode = mode;
            }
            return;
        }
        // 2. contrôles du mode actif
        match self.mode {
            CameraMode::Atlas => {
                let sens = 0.0035;
                self.atlas.yaw -= input.look_dx as f64 * sens;
                self.atlas.pitch =
                    (self.atlas.pitch + input.look_dy as f64 * sens).clamp(-1.55, 1.55);
                if input.wheel != 0.0 {
                    let before = self.atlas.distance();
                    self.atlas.log_dist += input.wheel as f64 * 0.35;
                    self.atlas.set_distance(self.atlas.log_dist.exp());
                    let after = self.atlas.distance();
                    // Zoom-out, not elapsed wall time, determines the return to the origin.
                    // The ratio telescopes across wheel events; fast and slow scrolls agree.
                    if input.wheel > 0.0 {
                        let remaining = |d: f64| {
                            1.0 - smootherstep(
                                (d - GLOBAL_BLEND_START)
                                    / (GLOBAL_ATLAS_DISTANCE - GLOBAL_BLEND_START),
                            )
                        };
                        if after >= GLOBAL_ATLAS_DISTANCE {
                            self.atlas.target = DVec3::ZERO;
                        } else if after > GLOBAL_BLEND_START {
                            let old = remaining(before);
                            self.atlas.target *=
                                (remaining(after) / old.max(1e-12)).clamp(0.0, 1.0);
                        }
                    }
                }
                if input.pan_dx != 0.0 || input.pan_dy != 0.0 {
                    let d = self.atlas.distance();
                    let right = self.atlas.direction().cross(DVec3::Y).normalize_or_zero();
                    let upv = right.cross(self.atlas.direction()).normalize_or_zero();
                    let k = d * 0.0016;
                    self.atlas.target +=
                        (-right * input.pan_dx as f64 + upv * input.pan_dy as f64) * k;
                }
                self.pos = self.atlas.position();
                self.quat = orientation_quat(self.atlas.yaw, self.atlas.pitch);
            }
            CameraMode::Free => {
                let st = &mut self.free;
                let sens = 0.0028;
                st.yaw -= input.look_dx as f64 * sens;
                st.pitch = (st.pitch + input.look_dy as f64 * sens).clamp(-1.55, 1.55);
                if input.wheel != 0.0 {
                    st.speed_level = (st.speed_level + input.wheel as f64 * 0.5).clamp(-2.0, 8.0);
                }
                let fwd = st.direction();
                let right = fwd.cross(DVec3::Y).normalize_or_zero();
                let up = right.cross(fwd).normalize_or_zero();
                let wish = fwd * input.move_fwd as f64
                    + right * input.move_strafe as f64
                    + up * input.move_up as f64;
                let wish = if wish.length_squared() > 1e-12 {
                    wish.normalize()
                } else {
                    DVec3::ZERO
                };
                let max_speed = st.max_speed() * if input.boost { 6.0 } else { 1.0 };
                // accélération progressive (constante de temps ~0.35s) + décélération fluide
                let tau = 0.35;
                let target_vel = wish * max_speed;
                let k = 1.0 - (-dt / tau).exp();
                st.vel += (target_vel - st.vel) * k;
                // freinage doux quand aucune entrée
                if wish.length_squared() < 1e-12 {
                    st.vel *= (-3.0 * dt).exp();
                }
                st.pos += st.vel * dt;
                self.pos = st.pos;
                self.quat = orientation_quat(st.yaw, st.pitch);
            }
        }
    }

    /// Distance caméra → cible courante (pour le HUD de position).
    pub fn info(&self) -> CameraInfo {
        let (target, dist) = match self.mode {
            CameraMode::Atlas => (self.atlas.target, self.atlas.distance()),
            CameraMode::Free => (self.pos + self.forward() * 1.0, 0.0),
        };
        CameraInfo {
            mode: self.mode,
            pos: [self.pos.x, self.pos.y, self.pos.z],
            target: [target.x, target.y, target.z],
            distance: dist,
            speed: match self.mode {
                CameraMode::Free => self.free.vel.length(),
                CameraMode::Atlas => 0.0,
            },
            transitioning: self.transition.is_some(),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct CameraInfo {
    pub mode: CameraMode,
    pub pos: [f64; 3],
    pub target: [f64; 3],
    pub distance: f64,
    pub speed: f64,
    pub transitioning: bool,
}

use serde::Serialize;

/// Extrait (yaw, pitch) d'un quaternion d'orientation.
pub fn quat_to_yaw_pitch(q: Quat) -> (f64, f64) {
    let f = q * Vec3::NEG_Z;
    dir_to_yaw_pitch(DVec3::new(f.x as f64, f.y as f64, f.z as f64))
}

pub fn dir_to_yaw_pitch(d: DVec3) -> (f64, f64) {
    let d = d.normalize_or_zero();
    let yaw = (-d.x).atan2(-d.z);
    let pitch = d.y.clamp(-1.0, 1.0).asin();
    (yaw, pitch)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atlas_position_matches_formula() {
        let a = AtlasState {
            target: DVec3::new(10.0, 20.0, 30.0),
            yaw: 0.3,
            pitch: -0.2,
            log_dist: 5.0f64.ln(),
            fov_y: 1.0,
        };
        let pos = a.position();
        let d = (pos - a.target).length();
        assert!((d - 5.0).abs() < 1e-9);
        // la caméra regarde la cible
        let fwd = (a.target - pos).normalize();
        let dir = a.direction();
        assert!(fwd.dot(dir) > 0.999999);
    }

    /// Scénario utilisateur exact : positionné sur une galaxie excentrée,
    /// on dézoome PAR CRANS de molette (événements discrets, comme un vrai
    /// scroll). Le trou noir (origine) doit finir AU CENTRE de la vue.
    /// Régression du bug « le trou noir se barre du centre quand on dézoome ».
    #[test]
    fn atlas_recentre_sur_le_trou_noir_apres_dezoom() {
        let mut rig = CameraRig::new();
        // positionné sur une galaxie excentrée, vue rapprochée
        rig.atlas.target = DVec3::new(600_000.0, -150_000.0, 450_000.0);
        rig.atlas.log_dist = 50_000f64.ln();
        rig.update(0.016, &InputState::default());
        // dézoome par crans (12 crans de molette, espacés, comme un scroll réel)
        let mut input = InputState {
            ..Default::default()
        };
        for _ in 0..12 {
            input.wheel = 1.0; // UN cran de molette, puis pause (scroll réel)
            rig.update(1.0 / 60.0, &input);
            input.wheel = 0.0;
            for _ in 0..8 {
                rig.update(1.0 / 60.0, &input); // pauses entre crans
            }
        }
        // on laisse la convergence se terminer (elle agit CHAQUE frame)
        for _ in 0..180 {
            rig.update(1.0 / 60.0, &InputState::default());
        }
        let off = rig.atlas.target.length();
        assert!(
            off < 15_000.0,
            "la cible doit revenir près du trou noir après dézoom (écart résiduel {off:.0})"
        );
        // et la vue galaxie proche ne bouge PAS : pas de recentrage à basse distance
        rig.atlas.log_dist = 200_000f64.ln();
        rig.atlas.target = DVec3::new(500_000.0, 0.0, 300_000.0);
        for _ in 0..120 {
            rig.update(1.0 / 60.0, &InputState::default());
        }
        let keep = (rig.atlas.target - DVec3::new(500_000.0, 0.0, 300_000.0)).length();
        assert!(
            keep < 1500.0,
            "en vue inférieure à l'échelle galactique, la cible reste stable (dérive {keep:.0})"
        );
    }

    #[test]
    fn zoom_out_centers_origin_immediately_at_global_scale() {
        for (yaw, pitch) in [(0.0, 0.0), (1.7, 0.45), (-2.4, -0.7)] {
            let mut rig = CameraRig::new();
            rig.atlas.target = DVec3::new(600_000.0, -150_000.0, 450_000.0);
            rig.atlas.yaw = yaw;
            rig.atlas.pitch = pitch;
            rig.atlas.set_distance(1.1e6);
            rig.update(
                1.0 / 60.0,
                &InputState {
                    wheel: 2.0,
                    ..Default::default()
                },
            );
            assert_eq!(rig.atlas.target, DVec3::ZERO);
            let clip = rig.view_proj(16.0 / 9.0) * (-rig.position()).as_vec3().extend(1.0);
            assert!(clip.w > 0.0);
            assert!((clip.x / clip.w).abs() < 1e-5);
            assert!((clip.y / clip.w).abs() < 1e-5);
        }
    }

    #[test]
    fn wheel_interrupts_flight_without_losing_global_center() {
        let mut rig = CameraRig::new();
        rig.fly_to(DVec3::new(500_000.0, 200_000.0, 300_000.0), 100.0);
        rig.update(0.1, &InputState::default());
        rig.update(
            0.016,
            &InputState {
                wheel: 3.0,
                ..Default::default()
            },
        );
        assert!(rig.transition.is_none());
        assert_eq!(rig.atlas.target, DVec3::ZERO);
    }

    #[test]
    fn zoom_out_is_independent_of_wheel_event_spacing() {
        let mut a = CameraRig::new();
        a.atlas.target = DVec3::new(600_000.0, -150_000.0, 450_000.0);
        a.atlas.set_distance(1.1e6);
        let mut b = a.clone();
        a.update(
            1.0 / 60.0,
            &InputState {
                wheel: 1.0,
                ..Default::default()
            },
        );
        for _ in 0..10 {
            b.update(
                1.0 / 60.0,
                &InputState {
                    wheel: 0.1,
                    ..Default::default()
                },
            );
            b.update(0.1, &InputState::default());
        }
        assert!((a.atlas.target - b.atlas.target).length() < 1.0);
    }

    #[test]
    fn mode_switch_preserves_position_and_orientation() {
        let mut rig = CameraRig::new();
        rig.update(0.016, &InputState::default());
        let p0 = rig.position();
        let f0 = rig.forward();
        rig.set_mode(CameraMode::Free);
        // pendant la transition, position reste proche du départ
        assert!((rig.position() - p0).length() < 1.0);
        rig.update(10.0, &InputState::default()); // termine la transition
        assert_eq!(rig.mode, CameraMode::Free);
        assert!((rig.position() - p0).length() < 1e-6);
        let f1 = rig.forward();
        assert!(
            (f1 - f0).length() < 1e-3,
            "orientation conservée: {f0:?} vs {f1:?}"
        );
    }

    #[test]
    fn free_camera_accelerates_and_decelerates() {
        let mut rig = CameraRig::new();
        rig.set_mode(CameraMode::Free);
        rig.update(10.0, &InputState::default());
        let p0 = rig.position();
        let input = InputState {
            move_fwd: 1.0,
            ..Default::default()
        };
        for _ in 0..120 {
            rig.update(1.0 / 60.0, &input);
        }
        let moved = (rig.position() - p0).length();
        assert!(moved > 1.0, "la caméra a avancé de {moved}");
        let v = rig.free.vel.length();
        assert!(
            v > 0.5 * rig.free.max_speed(),
            "vitesse atteinte {v} / max {}",
            rig.free.max_speed()
        );
        // relâche : décélération
        for _ in 0..600 {
            rig.update(1.0 / 60.0, &InputState::default());
        }
        assert!(rig.free.vel.length() < rig.free.max_speed() * 0.01);
    }

    #[test]
    fn fly_to_reaches_target() {
        let mut rig = CameraRig::new();
        rig.update(0.016, &InputState::default());
        let tgt = DVec3::new(1.0e5, -2.0e5, 3.0e5);
        rig.fly_to(tgt, 500.0);
        for _ in 0..600 {
            rig.update(1.0 / 60.0, &InputState::default());
        }
        let info = rig.info();
        assert!(!info.transitioning);
        assert!((DVec3::from(info.target) - tgt).length() < 1e-6);
        assert!((info.distance - 500.0).abs() / 500.0 < 1e-3);
    }

    #[test]
    fn cancel_travel_stays_in_place() {
        let mut rig = CameraRig::new();
        rig.atlas.set_distance(500_000.0);
        rig.update(0.016, &InputState::default());
        let tgt = DVec3::new(500_000.0, 200_000.0, -300_000.0);
        rig.fly_to(tgt, 200.0);
        for _ in 0..20 {
            rig.update(1.0 / 60.0, &InputState::default());
        }
        let pos_before = rig.position();
        rig.interrupt_travel();
        rig.update(1.0 / 60.0, &InputState::default());
        let pos_after = rig.position();
        assert!(
            (pos_after - pos_before).length() < 1.0,
            "annuler le voyage ne doit pas téléporter: {:?} vs {:?}",
            pos_before,
            pos_after
        );
    }

    #[test]
    fn picking_ray_through_projection() {
        let mut rig = CameraRig::new();
        rig.update(0.016, &InputState::default());
        let aspect = 16.0 / 9.0;
        let vp = rig.view_proj(aspect);
        // point devant la caméra, en coordonnées relatives
        let rel = rig.forward().as_vec3() * 100.0;
        let p = vp.project_point3(rel);
        let px = (p.x * 0.5 + 0.5) * 1920.0;
        let py = (1.0 - (p.y * 0.5 + 0.5)) * 1080.0;
        let ray = rig.picking_ray(px, py, 1920.0, 1080.0);
        let cos = ray.angular_cos_to(rig.position() + DVec3::from(rel) * 1.0);
        assert!(
            cos > 0.999999,
            "rayon passe par le point projeté (cos={cos})"
        );
    }
}
