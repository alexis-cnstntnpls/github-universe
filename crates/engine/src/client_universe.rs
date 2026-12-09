//! # ClientUniverse — univers côté client (moteur)
//!
//! Stocke les tuiles de région streamées depuis le backend, maintient les
//! requêtes de streaming, produit la traversée LOD (frustum + taille écran)
//! et fait le picking CPU par rayon.
//!
//! Convention des tuiles : `aggs[0]` = agrégat du nœud lui-même (self),
//! `aggs[1..]` = agrégats des enfants. Les étoiles d'une tuile sont les
//! repos du nœud (tuile feuille) ou du sous-arbre (tuile peu profonde).

use glam::DVec3;
use gu_data_model::wire::{RegionTile, WireAgg, WireStar};
use gu_data_model::{GalaxyInfo, RepoId, UniverseMeta};
use gu_renderer::{
    AggInstGpu, DrawList, LinkDraw, LinkVertGpu, MAX_TILE_SLOTS, StarDraw, StarInstGpu,
};
use gu_spatial::{Frustum, NodeCode, Ray, screen_size_px};

/// Bit « étoile échantillonnée » (nuage de forme d'une galaxie lointaine).
/// Doit rester synchronisé avec `gu_api::FLAG_SAMPLED`.
const FLAG_SAMPLED: u8 = 64;

fn gu_api_sampled_flag() -> u8 {
    FLAG_SAMPLED
}

/// Rayon de picking étoile (px) autour du curseur.
const PICK_RADIUS_PX: f32 = 16.0;
/// Rayon projeté minimal pour qu'une galaxie soit cliquable (px).
const GALAXY_PICK_MIN_PX: f32 = 14.0;

/// Résultat de picking écran : étoile (repo) OU galaxie (communauté).
#[derive(Debug, Clone)]
pub struct ScreenPick {
    /// 0 = étoile, 1 = galaxie
    pub kind: u8,
    pub id: RepoId,
    pub pos: [f64; 3],
    pub radius: f32,
    pub name: String,
    pub screen: [f32; 2],
}
use std::collections::{HashMap, HashSet, VecDeque};

pub const DEFAULT_STREAM_MAX_DEPTH: u8 = 12;

pub struct Tile {
    pub code: NodeCode,
    pub anchor: [f64; 3],
    pub stars: Vec<WireStar>,
    pub names: Vec<String>,
    /// aggs[0] = self, puis enfants
    pub aggs: Vec<WireAgg>,
    pub links: Vec<gu_data_model::wire::WireLink>,
    pub slot: Option<usize>,
    pub self_agg: WireAgg,
}

// ---------------------------------------------------------------------------
// Requêtes pour les systèmes planétaires (relations réelles entre repos)
// ---------------------------------------------------------------------------

impl ClientUniverse {
    /// Position affichée d'un point appartenant à une galaxie animée.
    ///
    /// Cette formule est volontairement identique à celle des shaders
    /// `stars`, `links` et `aggregate` : le rendu, les labels et le picking
    /// restent verrouillés dans le même plan 3D pendant la rotation.
    pub fn rotated_world(&self, world: [f64; 3], community: u32, time: f32) -> [f64; 3] {
        let Some(g) = self.galaxies.iter().find(|g| g.id == community) else {
            return world;
        };
        let center = DVec3::from(g.centroid);
        let eu = DVec3::from(g.basis[0]);
        let ev = DVec3::from(g.basis[1]);
        let en = DVec3::from(g.basis[2]);
        let local = DVec3::from(world) - center;
        let x = local.dot(eu);
        let y = local.dot(ev);
        let z = local.dot(en);
        let direction = if community & 1 == 0 { 1.0 } else { -1.0 };
        let speed = 0.035 + 0.030 * ((community as f32 * 0.381_966).fract());
        let angle = (time * speed * direction) as f64;
        let (sn, cs) = angle.sin_cos();
        (center + eu * (x * cs - y * sn) + ev * (x * sn + y * cs) + en * z).to_array()
    }

    /// Étoile complète par id dans les tuiles chargées (position MONDE incluse).
    pub fn star_info(&self, id: RepoId) -> Option<(WireStar, [f64; 3])> {
        for t in self.tiles.values() {
            if let Some(s) = t.stars.iter().find(|s| s.id == id) {
                let world = [
                    t.anchor[0] + s.pos[0] as f64,
                    t.anchor[1] + s.pos[1] as f64,
                    t.anchor[2] + s.pos[2] as f64,
                ];
                return Some((*s, world));
            }
        }
        None
    }

    /// Relations réelles d'une étoile dans les tuiles chargées : ids liés + poids.
    pub fn relations_of(&self, id: RepoId) -> Vec<(RepoId, f32)> {
        let mut out: HashMap<RepoId, f32> = HashMap::new();
        for t in self.tiles.values() {
            for l in &t.links {
                if l.a == id {
                    *out.entry(l.b).or_insert(0.0) += l.weight;
                } else if l.b == id {
                    *out.entry(l.a).or_insert(0.0) += l.weight;
                }
            }
        }
        let mut v: Vec<(RepoId, f32)> = out.into_iter().collect();
        v.sort_by(|x, y| y.1.partial_cmp(&x.1).unwrap_or(std::cmp::Ordering::Equal));
        v
    }

    /// L'étoile la plus massive (repo réel le plus populaire) parmi les tuiles
    /// chargées dans un rayon d'un point — l'« étoile amiral » d'une galaxie.
    /// Ignore les étoiles échantillonnées (LOD galaxie) au profit des vraies.
    pub fn biggest_star_near(&self, center: DVec3, radius: f64) -> Option<RepoId> {
        let mut best: Option<(f32, RepoId)> = None;
        for t in self.tiles.values() {
            for s in &t.stars {
                if (s.flags & gu_api_sampled_flag()) != 0 {
                    continue;
                }
                let w = [
                    t.anchor[0] + s.pos[0] as f64,
                    t.anchor[1] + s.pos[1] as f64,
                    t.anchor[2] + s.pos[2] as f64,
                ];
                let d = DVec3::new(w[0] - center.x, w[1] - center.y, w[2] - center.z).length();
                if d > radius {
                    continue;
                }
                if best.is_none_or(|(bs, _)| s.size > bs) {
                    best = Some((s.size, s.id));
                }
            }
        }
        best.map(|(_, id)| id)
    }
}

/// État d'une tuile en streaming — plus jamais « demandée pour toujours » :
/// chaque tuile manquante est DANS UN ÉTAT, avec un âge, des tentatives et
/// un statut permanent éventuel.
#[derive(Debug, Clone)]
pub struct TilePending {
    pub attempts: u8,
    /// temps depuis la dernière émission (s)
    pub age_s: f32,
    /// true = n'est plus jamais demandée (vide CONFIRMÉ par le serveur, ou
    /// échecs répétés) — état terminal distinct d'une panne
    pub permanent: bool,
}
impl TilePending {
    /// en vol : attend la réponse depuis moins de TIMEOUT
    pub fn in_flight(&self) -> bool {
        self.age_s < Self::TIMEOUT_S
    }
    pub const TIMEOUT_S: f32 = 4.0;
    pub const MAX_ATTEMPTS: u8 = 4;
    /// au-delà, une entrée non-morte est oubliée : une future visite repart
    /// de zéro (l'utilisateur a quitté la région)
    pub const FORGET_S: f32 = 90.0;
    /// au-delà, une entrée MORTE est aussi oubliée : le serveur a une
    /// nouvelle chance (auto-guérison) sans être martelé
    pub const FORGET_DEAD_S: f32 = 600.0;
    /// backoff exponentiel entre les tentatives
    pub fn backoff_s(attempts: u8) -> f32 {
        1.5f32.powi(attempts as i32 - 1).min(10.0)
    }
}

/// Plafond CPU des tuiles chargées (LRU) : un déplacement prolongé ne doit
/// pas croître en mémoire indéfiniment.
pub const MAX_CPU_TILES: usize = 512;

pub struct ClientUniverse {
    pub meta: Option<UniverseMeta>,
    pub galaxies: Vec<GalaxyInfo>,
    pub tiles: HashMap<NodeCode, Tile>,
    pub slot_of: HashMap<NodeCode, usize>,
    pub free_slots: VecDeque<usize>,
    /// tuiles en vol / en backoff / confirmées vides ou mortes
    pub pending: HashMap<NodeCode, TilePending>,
    /// codes confirmés VIDES par le serveur (404 légitime) — jamais redemandés
    pub confirmed_empty: HashSet<NodeCode>,
    /// dernière utilisation de chaque tuile (LRU, âge de frame moteur)
    pub tile_last_use: HashMap<NodeCode, u64>,
    /// nombre de tuiles vivantes contenant chaque étoile (éviction sûre
    /// de by_id : une étoile peut vivre dans plusieurs tuiles)
    pub star_refs: HashMap<RepoId, u32>,
    /// compteur global de frames (pour l'horloge du LRU)
    pub frame_no: u64,
    pub by_id: HashMap<RepoId, ([f64; 3], String)>,
    /// mode sans streaming (données synthétiques de test du moteur)
    pub no_stream: bool,
    pub stream_max_depth: u8,
    pub total_stars_loaded: usize,
}

impl Default for ClientUniverse {
    fn default() -> Self {
        Self {
            meta: None,
            galaxies: Vec::new(),
            tiles: HashMap::new(),
            slot_of: HashMap::new(),
            free_slots: (0..MAX_TILE_SLOTS - 1).collect(), // le dernier slot est réservé au système (anneaux)
            pending: HashMap::new(),
            confirmed_empty: HashSet::new(),
            tile_last_use: HashMap::new(),
            star_refs: HashMap::new(),
            frame_no: 0,
            by_id: HashMap::new(),
            no_stream: false,
            stream_max_depth: DEFAULT_STREAM_MAX_DEPTH,
            total_stars_loaded: 0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct LodParams {
    /// taille écran (px) au-dessus de laquelle on éclate un nœud en enfants
    pub split_px: f32,
    /// taille écran minimale pour dessiner les étoiles individuelles
    pub star_px: f32,
    /// profondeur max de récursion
    pub max_draw_depth: u8,
    /// nombre max de requêtes de tuiles par frame
    pub max_requests_per_frame: usize,
    /// nombre max d'instances dessinées par frame (qualité adaptative)
    pub max_instances: usize,
}

impl Default for LodParams {
    fn default() -> Self {
        Self {
            split_px: 130.0,
            star_px: 2.5,
            max_draw_depth: 16,
            max_requests_per_frame: 6,
            max_instances: 250_000,
        }
    }
}

impl ClientUniverse {
    /// Ingère une tuile binaire (format GUR1). Renvoie le nombre d'étoiles.
    pub fn ingest_region(&mut self, bytes: &[u8]) -> Result<usize, gu_data_model::wire::WireError> {
        let tile = RegionTile::decode(bytes)?;
        let code = NodeCode {
            depth: tile.depth,
            code: tile.node_code,
        };
        let n = tile.stars.len();

        // agrégat self : aggs[0] si fourni, sinon calculé depuis les étoiles
        let self_agg = if !tile.aggs.is_empty() {
            tile.aggs[0]
        } else {
            Self::compute_self_agg(code, tile.anchor, &tile.stars)
        };
        let mut aggs = tile.aggs;
        if aggs.is_empty() {
            aggs.push(self_agg);
        }

        // index id → position monde (names est parallèle à stars)
        for (i, s) in tile.stars.iter().enumerate() {
            let world = [
                tile.anchor[0] + s.pos[0] as f64,
                tile.anchor[1] + s.pos[1] as f64,
                tile.anchor[2] + s.pos[2] as f64,
            ];
            let name = tile.names.get(i).cloned().unwrap_or_default();
            self.by_id.insert(s.id, (world, name));
        }

        // décompte EXACT : l'ancien total cumulait les ré-ingestions
        if let Some(prev) = self.tiles.get(&code) {
            self.total_stars_loaded -= prev.stars.len().min(self.total_stars_loaded);
        }
        self.total_stars_loaded += n;
        // l'ancienne version de la tuile (ré-ingestion / doublon) est
        // remplacée : son étoilage revient au refcount correct ci-dessous.
        if let Some(prev) = self.tiles.get(&code) {
            for st in &prev.stars {
                if let Some(r) = self.star_refs.get_mut(&st.id) {
                    *r = r.saturating_sub(1);
                    if *r == 0 {
                        self.star_refs.remove(&st.id);
                    }
                }
            }
        }
        for st in &tile.stars {
            *self.star_refs.entry(st.id).or_insert(0) += 1;
        }
        self.pending.remove(&code);
        self.tile_last_use.insert(code, self.frame_no);
        self.tiles.insert(
            code,
            Tile {
                code,
                anchor: tile.anchor,
                stars: tile.stars,
                names: tile.names,
                aggs,
                links: tile.links,
                slot: None,
                self_agg,
            },
        );
        self.evict_cpu_tiles();
        Ok(n)
    }

    /// Agrégat du nœud lui-même, calculé depuis ses étoiles.
    /// Les positions wire sont relatives à l'ancre : le centroïde aussi.
    fn compute_self_agg(code: NodeCode, _anchor: [f64; 3], stars: &[WireStar]) -> WireAgg {
        let mut c = [0f64; 3];
        let mut col = [0u64; 3];
        let mut activity = 0f64;
        for s in stars {
            c[0] += s.pos[0] as f64;
            c[1] += s.pos[1] as f64;
            c[2] += s.pos[2] as f64;
            col[0] += (s.color & 255) as u64;
            col[1] += ((s.color >> 8) & 255) as u64;
            col[2] += ((s.color >> 16) & 255) as u64;
            activity += s.intensity as f64;
        }
        let n = stars.len();
        let nf = n.max(1) as f64;
        let packed = if n > 0 {
            (((col[2] / n as u64) as u32) << 16)
                | (((col[1] / n as u64) as u32) << 8)
                | ((col[0] / n as u64) as u32)
                | (255u32 << 24)
        } else {
            0xFF8A8F98
        };
        WireAgg {
            code: code.code,
            count: n as u32,
            centroid: [(c[0] / nf) as f32, (c[1] / nf) as f32, (c[2] / nf) as f32],
            size: code.half_size() as f32,
            color: packed,
            activity: (activity / nf) as f32,
            flags: 0,
            _pad: [0; 3],
        }
    }

    /// Alloue un slot GPU pour une tuile (éviction LRU si plein).
    pub fn acquire_slot(&mut self, code: NodeCode) -> Option<usize> {
        if let Some(s) = self.slot_of.get(&code).copied() {
            return Some(s);
        }
        let slot = if let Some(s) = self.free_slots.pop_front() {
            s
        } else {
            // Evict the least recently used non-root GPU tile, not a random HashMap entry.
            let victim = self
                .slot_of
                .iter()
                .filter(|(c, _)| **c != NodeCode::ROOT)
                .min_by_key(|(c, _)| {
                    (
                        self.tile_last_use.get(*c).copied().unwrap_or(0),
                        std::cmp::Reverse(c.depth),
                        c.code,
                    )
                })
                .map(|(c, s)| (*c, *s));
            match victim {
                Some((c, s)) => {
                    self.slot_of.remove(&c);
                    if let Some(t) = self.tiles.get_mut(&c) {
                        t.slot = None;
                    }
                    s
                }
                None => return None,
            }
        };
        self.slot_of.insert(code, slot);
        Some(slot)
    }

    pub fn release_slot(&mut self, code: &NodeCode) {
        if let Some(s) = self.slot_of.remove(code) {
            self.free_slots.push_back(s);
        }
    }

    // ------------------------------------------------------------------
    // Machine d'état du streaming
    // ------------------------------------------------------------------

    /// Une tuile manquante peut-elle être demandée maintenant ?
    /// false si : chargée, confirmée vide, en vol, en backoff, ou morte.
    pub fn tile_requestable(&self, code: NodeCode) -> bool {
        if self.tiles.contains_key(&code) {
            return false; // déjà chargée
        }
        if self.confirmed_empty.contains(&code) {
            return false; // vide confirmé par le serveur : état terminal
        }
        match self.pending.get(&code) {
            None => true, // jamais demandée
            Some(p) => {
                if p.permanent {
                    return false; // morte après épuisement des tentatives
                }
                if p.in_flight() {
                    return false; // réponse attendue
                }
                if p.attempts >= TilePending::MAX_ATTEMPTS {
                    return false; // plus de tentatives : sera marquée morte au tick
                }
                // timeout écoulé : devient ré-émissible après le backoff
                p.age_s >= TilePending::TIMEOUT_S + TilePending::backoff_s(p.attempts)
            }
        }
    }

    /// Marque une demande comme émise (en vol), avec une tentative de plus.
    pub fn emit_request(&mut self, code: NodeCode) {
        let p = self.pending.entry(code).or_insert(TilePending {
            attempts: 0,
            age_s: 0.0,
            permanent: false,
        });
        p.attempts += 1;
        p.age_s = 0.0;
    }

    /// Fait avancer l'horloge du streaming :
    /// - âge les demandes en vol ;
    /// - marque morte une tuile dont la DERNIÈRE tentative a expiré
    ///   (toutes épuisées) — plus jamais redemandée ;
    /// - purge les entrées oubliées : une tuile que plus rien ne regarde
    ///   depuis FORGET_S repartira de zéro à sa prochaine visite
    ///   (auto-guérison si le serveur se rétablit, mémoire bornée).
    pub fn tick_streaming(&mut self, dt: f32) {
        if self.pending.is_empty() {
            return;
        }
        for p in self.pending.values_mut() {
            p.age_s += dt;
        }
        let dead: Vec<NodeCode> = self
            .pending
            .iter()
            .filter(|(_, p)| {
                !p.permanent
                    && p.attempts >= TilePending::MAX_ATTEMPTS
                    && p.age_s > TilePending::TIMEOUT_S
            })
            .map(|(c, _)| *c)
            .collect();
        for c in dead {
            // morte : gardée (peu nombreuses) mais plus demandable
            if let Some(p) = self.pending.get_mut(&c) {
                p.permanent = true;
            }
        }
        // purge mémoire : entrées plus regardées depuis longtemps
        // (les mortes attendent FORGET_DEAD_S : le serveur a une nouvelle
        // chance, mais sans être martelé)
        let stale: Vec<NodeCode> = self
            .pending
            .iter()
            .filter(|(_, p)| {
                p.age_s > TilePending::FORGET_DEAD_S
                    || (!p.permanent && p.age_s > TilePending::FORGET_S)
            })
            .map(|(c, _)| *c)
            .collect();
        for c in stale {
            self.pending.remove(&c);
        }
    }

    /// Résultat asynchrone d'une requête de tuile.
    /// - ok=false : échec temporaire (réseau/5xx) → retry avec backoff.
    /// - empty=true : le serveur confirme l'absence de données (404) →
    ///   états terminaux, jamais redemandée (mais reste retirables si le
    ///   layout change de version : voir reset_for_new_layout).
    /// - ok=true : succès — la tuile arrive par ingest_region (no-op ici).
    pub fn on_region_result(&mut self, depth: u8, code: u64, ok: bool, empty: bool) {
        let key = NodeCode { depth, code };
        if self.tiles.contains_key(&key) {
            return; // déjà ingérée : rien à faire
        }
        if empty {
            self.pending.remove(&key);
            self.confirmed_empty.insert(key);
            return;
        }
        match self.pending.get_mut(&key) {
            None => {
                // réponse non sollicitée (rare) : compte comme une tentative échouée
                self.pending.insert(
                    key,
                    TilePending {
                        attempts: 1,
                        age_s: TilePending::TIMEOUT_S,
                        permanent: false,
                    },
                );
            }
            Some(p) => {
                if !ok {
                    // expire immédiatement ; le backoff décidera du retry
                    p.age_s = p.age_s.max(TilePending::TIMEOUT_S);
                }
                // ok sans tuile (ex. 204) : garde la demande en vol jusqu'au timeout
            }
        }
    }

    /// Nouvelle version du layout : les anciens « vides confirmés » et états
    /// morts ne sont plus valides — tout redevient demandable.
    pub fn reset_streaming(&mut self) {
        self.confirmed_empty.clear();
        self.pending.clear();
    }

    /// Éviction LRU des tuiles CPU au-delà de `limit` (borné : un long
    /// déplacement ne doit pas faire croître la mémoire indéfiniment).
    /// Libère aussi le slot GPU de la victime.
    fn evict_cpu_tiles_with(&mut self, limit: usize) {
        if self.tiles.len() <= limit {
            return;
        }
        // victimes = les moins récemment utilisées
        let mut order: Vec<(NodeCode, u64)> = self
            .tiles
            .keys()
            .map(|c| (*c, self.tile_last_use.get(c).copied().unwrap_or(0)))
            .collect();
        // Keep the root and the most recently touched tile when timestamps tie.
        order.sort_by_key(|(code, u)| (*u, std::cmp::Reverse(code.depth), code.code));
        let excess = self.tiles.len().saturating_sub(limit);
        for (code, _) in order.into_iter().take(excess) {
            self.release_slot(&code);
            if let Some(t) = self.tiles.remove(&code) {
                self.tile_last_use.remove(&code);
                self.total_stars_loaded = self.total_stars_loaded.saturating_sub(t.stars.len());
                // l'étoile peut vivre dans d'autres tuiles : by_id ne meurt
                // qu'à refcount nul.
                for st in &t.stars {
                    if let Some(r) = self.star_refs.get_mut(&st.id) {
                        *r = r.saturating_sub(1);
                        if *r == 0 {
                            self.star_refs.remove(&st.id);
                            self.by_id.remove(&st.id);
                        }
                    }
                }
            }
        }
    }

    pub fn evict_cpu_tiles(&mut self) {
        self.evict_cpu_tiles_with(MAX_CPU_TILES);
    }

    /// Construit les buffers GPU d'une tuile (à appeler après acquire_slot).
    pub fn gpu_buffers(
        &self,
        code: NodeCode,
    ) -> (Vec<StarInstGpu>, Vec<AggInstGpu>, Vec<LinkVertGpu>) {
        let Some(tile) = self.tiles.get(&code) else {
            return (vec![], vec![], vec![]);
        };
        let stars: Vec<StarInstGpu> = tile
            .stars
            .iter()
            .map(|s| StarInstGpu {
                pos_size: [s.pos[0], s.pos[1], s.pos[2], s.size],
                color: s.color,
                pulse: s.pulse,
                intensity: s.intensity,
                flags: s.flags as u32,
                lang: s.lang as u32,
                stars_log: s.stars_log as u32,
                community: s.community as u32,
                _pad: 0,
            })
            .collect();
        let tile_comm: u32 = if let Some(first) = tile.stars.first() {
            if tile.stars.iter().all(|s| s.community == first.community) {
                first.community as u32 + 1
            } else {
                0
            }
        } else {
            0
        };
        let aggs: Vec<AggInstGpu> = tile
            .aggs
            .iter()
            .map(|a| AggInstGpu {
                centroid_size: [a.centroid[0], a.centroid[1], a.centroid[2], a.size],
                color: a.color,
                activity: a.activity,
                count_log: (a.count as f32 + 1.0).log10(),
                flags: a.flags as u32,
                community: tile_comm,
                _pad: [0; 3],
            })
            .collect();
        // liens : lignes entre étoiles de la tuile (positions relatives à l'ancre)
        let star_of: HashMap<u64, ([f32; 3], u16)> = tile
            .stars
            .iter()
            .map(|s| (s.id, (s.pos, s.community)))
            .collect();
        let mut links = Vec::new();
        for l in &tile.links {
            if let (Some(&(a, ca)), Some(&(b, cb))) = (star_of.get(&l.a), star_of.get(&l.b)) {
                let comm = if ca == cb { ca as u32 + 1 } else { 0 };
                links.push(LinkVertGpu {
                    pos_w: [a[0], a[1], a[2], l.weight],
                    meta: [comm, 0, 0, 0],
                });
                links.push(LinkVertGpu {
                    pos_w: [b[0], b[1], b[2], l.weight],
                    meta: [comm, 0, 0, 0],
                });
            }
        }
        (stars, aggs, links)
    }

    /// Traversée LOD : produit la draw list + les requêtes de tuiles manquantes.
    pub fn traverse(
        &mut self,
        cam_pos: DVec3,
        frustum: &Frustum,
        fov_y: f32,
        view_height_px: f32,
        params: &LodParams,
    ) -> (DrawList, Vec<NodeCode>) {
        let mut draws = DrawList::default();
        let mut requests: Vec<NodeCode> = Vec::new();
        let mut requested_this_frame = 0usize;
        let mut budget = params.max_instances;
        self.frame_no = self.frame_no.wrapping_add(1);

        // pile de traversal : (code, parent_slot, index_dans_aggs_parent)
        let mut stack: Vec<(NodeCode, Option<(usize, u32, bool)>)> = vec![(NodeCode::ROOT, None)];
        while let Some((code, parent_hint)) = stack.pop() {
            let center = code.center();
            let radius = code.half_size() * 1.7321;
            let dist = cam_pos.distance(DVec3::from(center));
            // culling frustum (sphère circonscrite, en relatif caméra)
            let rel = (DVec3::from(center) - cam_pos).as_vec3();
            if !frustum.sphere_visible(rel, radius as f32) {
                continue;
            }
            let px = screen_size_px(radius, dist, fov_y, view_height_px);

            // tuile visitée = utilisée (LRU) — marqué avant l'emprunt
            if self.tiles.contains_key(&code) {
                self.tile_last_use.insert(code, self.frame_no);
            }
            let tile = self.tiles.get(&code);
            match tile {
                None => {
                    // tuile manquante : la demander SEULEMENT si l'état le
                    // permet : pas en vol, pas en backoff, pas confirmée vide,
                    // pas morte après MAX_ATTEMPTS.
                    let loadable = self.tile_requestable(code);
                    if !self.no_stream
                        && code.depth <= self.stream_max_depth
                        && requested_this_frame < params.max_requests_per_frame
                        && loadable
                    {
                        self.emit_request(code);
                        requests.push(code);
                        requested_this_frame += 1;
                    }
                    // dessine l'agrégat du parent si disponible
                    if let Some((slot, idx, hidden)) = parent_hint
                        && budget > 0 && !hidden {
                            draws.agg_draws.push(StarDraw {
                                slot: slot as u32,
                                first_instance: idx,
                                instance_count: 1,
                            });
                            budget -= 1;
                        }
                }
                Some(t) => {
                    let Some(slot) = t.slot else { continue };
                    let has_children = t.aggs.len() > 1;
                    let split = px > params.split_px
                        && has_children
                        && code.depth < params.max_draw_depth
                        && code.depth < self.stream_max_depth;

                    if split {
                        // éclate en enfants ; l'agrégat self s'estompe progressivement
                        let blend =
                            smootherstep01((px - params.split_px * 0.75) / (params.split_px * 0.5));
                        draws.slot_fades.push((slot as u32, blend));
                        if budget > 0 && t.self_agg.flags & 128 == 0 && blend < 0.95 {
                            draws.agg_draws.push(StarDraw {
                                slot: slot as u32,
                                first_instance: 0,
                                instance_count: 1,
                            });
                            budget -= 1;
                        }
                        for (i, agg) in t.aggs.iter().enumerate().skip(1) {
                            let child = NodeCode {
                                depth: code.depth + 1,
                                code: agg.code,
                            };
                            stack.push((child, Some((slot, i as u32, agg.flags & 128 != 0))));
                        }
                    } else {
                        draws.slot_fades.push((slot as u32, 0.0));
                        // A fully resolved leaf already has its real stars. Drawing its
                        // aggregate too creates false luminous blobs and redundant draws.
                        let resolved_leaf = !has_children
                            && px > params.star_px
                            && !t.stars.is_empty()
                            && t.stars.len() <= budget
                            && t.stars.iter().all(|s| s.flags & FLAG_SAMPLED == 0);
                        if !resolved_leaf && px > 1.0 && budget > 0 && t.self_agg.flags & 128 == 0 {
                            draws.agg_draws.push(StarDraw {
                                slot: slot as u32,
                                first_instance: 0,
                                instance_count: 1,
                            });
                            budget -= 1;
                        }
                        // dessine les étoiles si la tuile est assez grosse à l'écran
                        if px > params.star_px && t.slot.is_some() && !t.stars.is_empty() {
                            let count = t.stars.len() as u32;
                            let take = count.min(budget as u32);
                            if take > 0 {
                                draws.star_draws.push(StarDraw {
                                    slot: slot as u32,
                                    first_instance: 0,
                                    instance_count: take,
                                });
                                // The halo shader discards all preview stars; skip the draw entirely.
                                if t.stars[..take as usize]
                                    .iter()
                                    .any(|s| s.flags & FLAG_SAMPLED == 0)
                                {
                                    draws.halo_draws.push(StarDraw {
                                        slot: slot as u32,
                                        first_instance: 0,
                                        instance_count: take,
                                    });
                                }
                                budget -= take as usize;
                            }
                        }
                        // liens (tuiles profondes uniquement — évite le fouillis en vue globale)
                        if !t.links.is_empty()
                            && px > params.split_px * 1.4
                            && code.depth >= 4
                            && t.slot.is_some()
                        {
                            draws.link_draws.push(LinkDraw {
                                slot: slot as u32,
                                first_vertex: 0,
                                vertex_count: (t.links.len() * 2) as u32,
                            });
                        }
                        // demande les enfants si on est proche et pas encore chargés
                        if has_children
                            && code.depth < self.stream_max_depth
                            && requested_this_frame < params.max_requests_per_frame
                        {
                            // collecte d'abord (l'emprunt de `t` vit), puis
                            // émission après libération — évite le conflit d'emprunt
                            let mut wanted: Vec<NodeCode> = Vec::new();
                            for agg in t.aggs.iter().skip(1) {
                                let child = NodeCode {
                                    depth: code.depth + 1,
                                    code: agg.code,
                                };
                                if requested_this_frame < params.max_requests_per_frame
                                    && self.tile_requestable(child)
                                {
                                    wanted.push(child);
                                    requested_this_frame += 1;
                                }
                            }
                            for child in wanted {
                                self.emit_request(child);
                                requests.push(child);
                            }
                        }
                    }
                }
            }
        }
        (draws, requests)
    }

    /// Vrai si l'étoile passe les filtres langage / popularité actifs.
    fn star_passes_filter(s: &WireStar, filter_langs: &[u32], filter_min_stars_log: f32) -> bool {
        if !filter_langs.is_empty() && !filter_langs.contains(&(s.lang as u32)) {
            return false;
        }
        if (s.stars_log as f32) < filter_min_stars_log {
            return false;
        }
        true
    }

    /// Picking en espace écran : On teste toutes les étoiles affichables de la
    /// frame (tuiles rendues uniquement, filtres actifs respectés, tri par
    /// distance écran puis profondeur) ; puis, à défaut, les galaxies.
    #[allow(clippy::too_many_arguments)]
    pub fn pick_screen(
        &self,
        px: f32,
        py: f32,
        cam_pos: DVec3,
        view_proj: glam::Mat4,
        width: f32,
        height: f32,
        proj_scale: f32,
        star_scale: f32,
        focus: Option<super::FocusGalaxy>,
        time: f32,
        filter_langs: &[u32],
        filter_min_stars_log: f32,
    ) -> Option<ScreenPick> {
        let mut best: Option<(RepoId, [f64; 3], f32, f32)> = None; // id, pos, d2, depth_z
        // En vue Univers, les repositories sont volontairement absents du
        // picking : seul le disque d'une galaxie peut être ciblé. Ils
        // deviennent interactifs une fois la galaxie ouverte.
        for tile in self.tiles.values().filter(|_| focus.is_some()) {
            if tile.slot.is_none() {
                continue; // tuile non rendue
            }
            for s in &tile.stars {
                if s.flags & gu_api_sampled_flag() != 0 {
                    continue; // preview de forme, pas cliquable
                }
                if !Self::star_passes_filter(s, filter_langs, filter_min_stars_log) {
                    continue;
                }
                let mut world = [
                    tile.anchor[0] + s.pos[0] as f64,
                    tile.anchor[1] + s.pos[1] as f64,
                    tile.anchor[2] + s.pos[2] as f64,
                ];
                if let Some(f) = focus {
                    if s.community as u32 != f.community {
                        continue;
                    }
                    world = self.rotated_world(world, s.community as u32, time);
                }
                let rel = (DVec3::from(world) - cam_pos).as_vec3();
                let dist = rel.length().max(1.0);
                let mut base_px = (s.size * star_scale * proj_scale / dist).clamp(1.1, 46.0);
                if focus.is_some() {
                    base_px = (base_px * 1.65).clamp(1.2, 38.0);
                }
                let hit_r = PICK_RADIUS_PX.max(base_px * 0.75);
                let Some((sx, sy, sz)) = gu_spatial::project(rel, view_proj, width, height) else {
                    continue;
                };
                let dx = sx - px;
                let dy = sy - py;
                let d2 = dx * dx + dy * dy;
                if d2 < hit_r * hit_r {
                    let better = match best {
                        None => true,
                        Some((_, _, bd2, bsz)) => {
                            // si deux étoiles se superposent à l'écran, la plus proche (sz) gagne
                            if (d2 - bd2).abs() < 25.0 {
                                sz < bsz
                            } else {
                                d2 < bd2
                            }
                        }
                    };
                    if better {
                        best = Some((s.id, world, d2, sz));
                    }
                }
            }
        }
        if let Some((id, pos, _, _)) = &best {
            let name = self
                .by_id
                .get(id)
                .map(|(_, n)| n.clone())
                .unwrap_or_default();
            return Some(ScreenPick {
                kind: 0,
                id: *id,
                pos: *pos,
                radius: 0.0,
                name,
                screen: [px, py],
            });
        }
        // pas d'étoile : teste les galaxies (disque projeté)
        let mut best_g: Option<(usize, [f64; 3], f32, f32)> = None; // idx, centroid, radius, dist
        let mut best_gd = f32::MAX;
        for (gi, g) in self.galaxies.iter().enumerate() {
            // vue isolée : seules les galaxies de la MÊME identité sont
            // cliquables (les autres sont masquées au rendu)
            if let Some(f) = focus
                && g.id != f.community {
                    continue;
                }
            let rel = (DVec3::from(g.centroid) - cam_pos).as_vec3();
            let dist = rel.length().max(1.0);
            let visual_scale = if focus.is_some() { 1.0 } else { 1.38 };
            let screen_r = g.radius as f32 * visual_scale * proj_scale / dist;
            if screen_r < GALAXY_PICK_MIN_PX {
                continue; // galaxie trop petite/lointaine pour être cliquée individuellement
            }
            let Some((sx, sy, _)) = gu_spatial::project(rel, view_proj, width, height) else {
                continue;
            };
            let dx = sx - px;
            let dy = sy - py;
            let d = (dx * dx + dy * dy).sqrt();
            if d < screen_r.max(GALAXY_PICK_MIN_PX * 2.0) && d < best_gd {
                best_gd = d;
                best_g = Some((gi, g.centroid, g.radius as f32, screen_r));
            }
        }
        if let Some((gi, centroid, radius, _)) = best_g {
            let g = &self.galaxies[gi];
            return Some(ScreenPick {
                kind: 1,
                id: g.id as RepoId,
                pos: centroid,
                radius,
                name: g.label.clone(),
                screen: [px, py],
            });
        }
        let _ = star_scale;
        None
    }

    pub fn pick(
        &self,
        ray: &Ray,
        _cam_pos: DVec3,
        fov_y: f32,
        view_height_px: f32,
    ) -> Option<(RepoId, [f64; 3], f64)> {
        let min_cos = (2.0f64 / view_height_px as f64 / (fov_y as f64 / 2.0).tan()).cos(); // ~2px d'ouverture
        let mut best: Option<(RepoId, [f64; 3], f64)> = None;
        for tile in self.tiles.values() {
            for s in &tile.stars {
                if s.flags & gu_api_sampled_flag() != 0 {
                    continue;
                }
                let world = [
                    tile.anchor[0] + s.pos[0] as f64,
                    tile.anchor[1] + s.pos[1] as f64,
                    tile.anchor[2] + s.pos[2] as f64,
                ];
                let to = DVec3::from(world) - ray.origin;
                let dist = to.length();
                if dist < 1e-9 {
                    continue;
                }
                // rayon angulaire effectif de l'étoile (taille monde, min 1.5px)
                let size_ang = (s.size as f64 / dist)
                    .atan()
                    .max(1.5 / view_height_px as f64 / (fov_y as f64 / 2.0).tan());
                let cosang = ray.dir.dot(to / dist);
                let cos_limit = (size_ang).cos().max(min_cos);
                if cosang >= cos_limit {
                    let score = cosang - size_ang * 0.5;
                    let better = match &best {
                        None => true,
                        Some((_, _, bs)) => score > *bs,
                    };
                    if better {
                        best = Some((s.id, world, score));
                    }
                }
            }
        }
        best
    }

    /// Candidats pour les labels : étoiles brillantes visibles (cap budget).
    /// Labels contextuels : ne labellise une étoile que si son sprite est
    /// réellement résolu à l'écran (même géométrie que le vertex shader) ;
    /// sinon, propose les noms des galaxies visibles (vue éloignée).
    #[allow(clippy::too_many_arguments)]
    pub fn label_candidates(
        &self,
        cam_pos: DVec3,
        view_proj: glam::Mat4,
        width: f32,
        height: f32,
        budget: usize,
        proj_scale: f32,
        star_scale: f32,
        focus: Option<super::FocusGalaxy>,
        time: f32,
        filter_langs: &[u32],
        filter_min_stars_log: f32,
        visible_stars: &[StarDraw],
    ) -> Vec<(RepoId, String, f32, f32, u8, u32)> {
        let min_sprite_px = if focus.is_some() { 2.4 } else { 7.0 };
        let mut out: Vec<(RepoId, String, f32, f32, f32, u8, u32)> = Vec::new();
        let mut visible = [None; MAX_TILE_SLOTS];
        for draw in visible_stars {
            if let Some(entry) = visible.get_mut(draw.slot as usize) {
                *entry = Some((draw.first_instance as usize, draw.instance_count as usize));
            }
        }
        // Même règle que le picking : aucun label de repository dans l'Univers.
        for tile in self.tiles.values().filter(|_| focus.is_some()) {
            let Some((first, count)) = tile.slot.and_then(|s| visible.get(s).copied().flatten())
            else {
                continue;
            };
            for (i, s) in tile.stars.iter().enumerate().skip(first).take(count) {
                if s.flags & gu_api_sampled_flag() != 0 {
                    continue;
                }
                if !Self::star_passes_filter(s, filter_langs, filter_min_stars_log) {
                    continue;
                }
                let in_focus = match focus {
                    Some(f) => s.community as u32 == f.community,
                    None => false,
                };
                if focus.is_some() && !in_focus {
                    continue;
                }
                let mut world = [
                    tile.anchor[0] + s.pos[0] as f64,
                    tile.anchor[1] + s.pos[1] as f64,
                    tile.anchor[2] + s.pos[2] as f64,
                ];
                if in_focus {
                    world = self.rotated_world(world, s.community as u32, time);
                }
                let rel = (DVec3::from(world) - cam_pos).as_vec3();
                let dist = rel.length().max(1.0);
                let mut base_px = (s.size * star_scale * proj_scale / dist).clamp(1.1, 46.0);
                if in_focus {
                    base_px = (base_px * 1.65).clamp(1.2, 38.0);
                }
                let halo_gate = ((base_px - 1.5) / 4.5).clamp(0.0, 1.0);
                let sprite_px = (base_px * 1.42).max(base_px * (1.62 + (2.35 - 1.62) * halo_gate));
                if sprite_px < min_sprite_px {
                    continue;
                }
                if let Some((sx, sy, _z)) = gu_spatial::project(rel, view_proj, width, height) {
                    let name = tile.names.get(i).cloned().unwrap_or_default();
                    if name.is_empty() {
                        continue;
                    }
                    out.push((
                        s.id,
                        name,
                        sx,
                        sy,
                        sprite_px * (0.5 + s.intensity),
                        0,
                        s.community as u32,
                    ));
                }
            }
        }
        out.sort_by(|a, b| b.4.partial_cmp(&a.4).unwrap_or(std::cmp::Ordering::Equal));

        // Les galaxies sont la carte de l'univers, pas un fallback : leur nom
        // reste présent dès que leur centre est projetable. Elles passent avant
        // les repositories, qui conservent leur budget contextuel.
        let mut kept: Vec<(RepoId, String, f32, f32, f32, u8, u32)> =
            Vec::with_capacity(budget.max(self.galaxies.len()));
        let mut gals: Vec<(RepoId, String, f32, f32, f32, u8, u32)> = Vec::new();
        for g in &self.galaxies {
            if let Some(f) = focus
                && g.id != f.community {
                    continue;
                }
            let rel = (DVec3::from(g.centroid) - cam_pos).as_vec3();
            let dist = rel.length().max(1.0);
            if let Some((sx, sy, _z)) = gu_spatial::project(rel, view_proj, width, height) {
                let visual_scale = if focus.is_some() { 1.0 } else { 1.38 };
                let screen_r = g.radius as f32 * visual_scale * proj_scale / dist;
                gals.push((g.id as RepoId, g.label.clone(), sx, sy, screen_r, 1, g.id));
            }
        }
        gals.sort_by(|a, b| b.4.partial_cmp(&a.4).unwrap_or(std::cmp::Ordering::Equal));
        kept.extend(gals.into_iter().take(16));

        // Anti-chevauchement pour les labels de repositories uniquement.
        for item in out {
            if kept.len() >= budget {
                break;
            }
            let overlaps = kept.iter().any(|k| {
                (k.2 - item.2).abs() < if k.5 == 1 { 118.0 } else { 86.0 }
                    && (k.3 - item.3).abs() < 24.0
            });
            if !overlaps {
                kept.push(item);
            }
        }
        kept.into_iter()
            .map(|(id, n, x, y, _, k, c)| (id, n, x, y, k, c))
            .collect()
    }

    /// Galaxie possédant une ÉTOILE, résolue par IDENTITÉ de communauté
    /// (celle de la tuile chargée contenant le repo) → (community_id,
    /// label, centre, rayon). Utilitaire d'identité pour la navigation et
    /// les diagnostics ; les repositories ne sont pas cliquables en Univers.
    pub fn galaxy_of_star(&self, repo_id: RepoId) -> Option<(u32, String, [f64; 3], f32)> {
        let mut community: Option<u16> = None;
        'outer: for tile in self.tiles.values() {
            // même critère que le picking : uniquement les tuiles rendues
            if tile.slot.is_none() {
                continue;
            }
            for s in &tile.stars {
                if s.id == repo_id {
                    community = Some(s.community);
                    break 'outer;
                }
            }
        }
        let cid = community? as u32;
        let g = self.galaxies.iter().find(|g| g.id == cid)?;
        Some((cid, g.label.clone(), g.centroid, g.radius as f32))
    }
}

fn smootherstep01(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cu() -> ClientUniverse {
        ClientUniverse::default()
    }

    #[test]
    fn tuile_jamais_demandee_est_demandable() {
        let u = cu();
        let code = NodeCode { depth: 3, code: 42 };
        assert!(u.tile_requestable(code));
    }

    /// Résolution exacte de la communauté d'une étoile (utilitaire de données).
    #[test]
    fn galaxy_of_star_par_identite_de_communaute() {
        use bytemuck::Zeroable;
        use gu_data_model::GalaxyShape;
        let mut u = cu();
        u.galaxies.push(GalaxyInfo {
            id: 7,
            label: "Intelligence artificielle".to_string(),
            keywords: vec![],
            color: [180, 120, 255],
            centroid: [1.2e6, 0.0, 0.0],
            radius: 5.0e4,
            count: 3,
            shape: GalaxyShape::Spiral,
            activity: 0.0,
            basis: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        });
        u.by_id
            .insert(42, ([1.2e6, 0.0, 0.0], "org/repo-42".to_string()));
        let code = NodeCode { depth: 3, code: 42 };
        u.tiles.insert(
            code,
            Tile {
                code,
                anchor: [1.2e6, 0.0, 0.0],
                stars: vec![WireStar {
                    id: 42,
                    pos: [0.0, 0.0, 0.0],
                    size: 3.0,
                    color: 0xb478ffff,
                    pulse: 0.0,
                    intensity: 1.0,
                    lang: 1,
                    stars_log: 250,
                    community: 7,
                    flags: 0,
                    _pad: [0; 5],
                }],
                names: vec!["org/repo-42".to_string()],
                aggs: vec![],
                links: vec![],
                slot: Some(0), // tuile rendue : même critère que le picking
                self_agg: WireAgg::zeroed(),
            },
        );
        let (cid, label, centroid, radius) = u.galaxy_of_star(42).expect("galaxie résolue");
        assert_eq!(cid, 7, "identité de communauté exacte");
        assert_eq!(label, "Intelligence artificielle");
        assert_eq!(centroid, [1.2e6, 0.0, 0.0]);
        assert!((radius - 5.0e4).abs() < 1.0);
        // étoile inconnue OU tuile non rendue OU galaxie absente → None
        // (le picking retombe alors sur le repo — pas d'invention).
        assert!(u.galaxy_of_star(999).is_none());
        u.tiles.get_mut(&code).unwrap().slot = None;
        assert!(
            u.galaxy_of_star(42).is_none(),
            "tuile non rendue : pas de résolution"
        );
        u.tiles.get_mut(&code).unwrap().slot = Some(0);
        u.galaxies.clear();
        assert!(
            u.galaxy_of_star(42).is_none(),
            "galaxie inconnue : pas de résolution"
        );
    }

    #[test]
    fn picking_global_ignore_les_repos_puis_les_active_dans_la_galaxie() {
        use bytemuck::Zeroable;
        use gu_data_model::GalaxyShape;
        let mut u = cu();
        u.galaxies.push(GalaxyInfo {
            id: 7,
            label: "Intelligence artificielle".into(),
            keywords: vec![],
            color: [120, 180, 255],
            centroid: [0.0, 0.0, -100.0],
            radius: 24.0,
            count: 1,
            shape: GalaxyShape::Spiral,
            activity: 0.8,
            basis: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        });
        let code = NodeCode { depth: 3, code: 17 };
        u.by_id.insert(42, ([0.0, 0.0, -100.0], "org/repo".into()));
        u.tiles.insert(
            code,
            Tile {
                code,
                anchor: [0.0, 0.0, -100.0],
                stars: vec![WireStar {
                    id: 42,
                    pos: [0.0; 3],
                    size: 8.0,
                    color: 0xffffffff,
                    pulse: 0.0,
                    intensity: 1.0,
                    lang: 1,
                    stars_log: 100,
                    community: 7,
                    flags: 0,
                    _pad: [0; 5],
                }],
                names: vec!["org/repo".into()],
                aggs: vec![],
                links: vec![],
                slot: Some(0),
                self_agg: WireAgg::zeroed(),
            },
        );
        let projection = glam::camera::rh::proj::directx::perspective(0.9, 4.0 / 3.0, 0.05, 1.0e8);
        let view = glam::camera::rh::view::look_at_mat4(
            glam::Vec3::ZERO,
            glam::Vec3::NEG_Z,
            glam::Vec3::Y,
        );
        let vp = projection * view;
        let global = u
            .pick_screen(
                400.0,
                300.0,
                DVec3::ZERO,
                vp,
                800.0,
                600.0,
                621.0,
                1.0,
                None,
                0.0,
                &[],
                0.0,
            )
            .expect("galaxie globale cliquable");
        assert_eq!(global.kind, 1, "le repo sous le curseur doit être ignoré");
        assert_eq!(global.id, 7);

        let focused = u
            .pick_screen(
                400.0,
                300.0,
                DVec3::ZERO,
                vp,
                800.0,
                600.0,
                621.0,
                1.0,
                Some(crate::FocusGalaxy {
                    community: 7,
                    center: [0.0, 0.0, -100.0],
                    radius: 24.0,
                }),
                0.0,
                &[],
                0.0,
            )
            .expect("repo cliquable dans sa galaxie");
        assert_eq!(focused.kind, 0);
        assert_eq!(focused.id, 42);
    }

    #[test]
    fn rotation_cpu_conserve_le_plan_et_suit_le_shader() {
        use gu_data_model::GalaxyShape;
        let mut u = cu();
        u.galaxies.push(GalaxyInfo {
            id: 0,
            label: "Test".into(),
            keywords: vec![],
            color: [120, 180, 255],
            centroid: [10.0, 20.0, 30.0],
            radius: 100.0,
            count: 1,
            shape: GalaxyShape::Spiral,
            activity: 1.0,
            basis: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        });
        let speed = 0.035_f32;
        let quarter_turn = std::f32::consts::FRAC_PI_2 / speed;
        let p = u.rotated_world([12.0, 20.0, 31.5], 0, quarter_turn);
        assert!((p[0] - 10.0).abs() < 1e-5);
        assert!((p[1] - 22.0).abs() < 1e-5);
        assert!((p[2] - 31.5).abs() < 1e-5);
    }

    #[test]
    fn en_vol_puis_backoff_puis_retry() {
        let mut u = cu();
        let code = NodeCode { depth: 3, code: 42 };
        u.emit_request(code); // 1re demande
        assert!(!u.tile_requestable(code), "en vol : pas redemandée");
        // attend le timeout (4 s)
        u.tick_streaming(4.5);
        assert!(
            !u.tile_requestable(code),
            "backoff de la 1re tentative pas encore écoulé"
        );
        u.tick_streaming(TilePending::backoff_s(1) + 0.1); // backoff écoulé
        assert!(u.tile_requestable(code), "ré-émissible après backoff");
        u.emit_request(code); // 2e tentative
        assert!(!u.tile_requestable(code));
    }

    #[test]
    fn echec_reseau_reessaie_apres_backoff() {
        let mut u = cu();
        let code = NodeCode { depth: 2, code: 7 };
        u.emit_request(code);
        // le serveur répond 500 : échec temporaire signalé
        u.on_region_result(2, 7, false, false);
        assert!(!u.tile_requestable(code), "backoff en cours");
        u.tick_streaming(TilePending::backoff_s(1) + 0.1);
        assert!(u.tile_requestable(code), "retry autorisé");
    }

    #[test]
    fn vide_confirme_nest_plus_jamais_demande() {
        let mut u = cu();
        let code = NodeCode {
            depth: 4,
            code: 100,
        };
        u.emit_request(code);
        u.on_region_result(4, 100, false, true); // 404 : vide confirmé
        assert!(u.confirmed_empty.contains(&code));
        u.tick_streaming(60.0);
        assert!(!u.tile_requestable(code), "état terminal");
    }

    #[test]
    fn mortes_apres_tentatives_epuisees() {
        let mut u = cu();
        let code = NodeCode { depth: 1, code: 3 };
        // épuise les tentatives
        for _ in 0..TilePending::MAX_ATTEMPTS {
            u.emit_request(code);
            u.on_region_result(1, 3, false, false); // échec réseau signalé
            // attend timeout + backoff pour la suivante
            u.tick_streaming(
                TilePending::TIMEOUT_S + TilePending::backoff_s(TilePending::MAX_ATTEMPTS) + 0.1,
            );
        }
        u.tick_streaming(1.0);
        assert!(!u.tile_requestable(code), "morte après MAX_ATTEMPTS");
        let p = u.pending.get(&code).expect("toujours dans pending");
        assert!(p.permanent, "marquée permanente");
    }

    #[test]
    fn timeout_solitaire_puis_mort_sans_retour_js() {
        // cas réel du bug : JS ne répond JAMAIS (fetch perdu). En production,
        // traverse() ré-émet quand tile_requestable() redevient vraie : la tuile
        // épuise ses tentatives puis meurt — sans bloquer les autres.
        let mut u = cu();
        let code = NodeCode { depth: 5, code: 9 };
        u.emit_request(code);
        let mut emissions = 1u8;
        for _ in 0..400 {
            u.tick_streaming(0.5); // 200 s simulées
            if emissions < TilePending::MAX_ATTEMPTS && u.tile_requestable(code) {
                u.emit_request(code); // traverse redemande
                emissions += 1;
            }
        }
        assert_eq!(
            emissions,
            TilePending::MAX_ATTEMPTS,
            "toutes les tentatives émises"
        );
        let p = u.pending.get(&code).expect("entrée morte conservée");
        assert!(p.permanent, "morte après épuisement");
        assert!(
            !u.tile_requestable(code),
            "plus jamais redemandée sans reset_streaming"
        );
        // auto-guérison : après FORGET_DEAD_S l'entrée morte est purgée —
        // une re-visite repart de zéro
        u.tick_streaming(TilePending::FORGET_DEAD_S + 2.0);
        assert!(
            u.pending.get(&code).is_none(),
            "entrée morte purgée à terme"
        );
        assert!(u.tile_requestable(code), "redemandable après guérison");
    }

    #[test]
    fn reset_streaming_reactive_les_terminales() {
        let mut u = cu();
        let code = NodeCode {
            depth: 4,
            code: 100,
        };
        u.on_region_result(4, 100, false, true);
        assert!(!u.tile_requestable(code));
        u.reset_streaming(); // nouvelle version du layout
        assert!(u.tile_requestable(code), "redemandable après reset");
    }

    #[test]
    fn eviction_lru_borne_et_purge() {
        let mut u = cu();
        // 8 tuiles factices, limite 4
        for i in 0..8u64 {
            let code = NodeCode { depth: 2, code: i };
            let mut stars = Vec::new();
            if i % 2 == 0 {
                // étoile partagée entre deux tuiles : id = i/2
                stars = vec![fake_star(i / 2)];
            }
            u.tiles.insert(
                code,
                Tile {
                    code,
                    anchor: [0.0; 3],
                    stars,
                    names: vec![],
                    aggs: vec![],
                    links: vec![],
                    slot: None,
                    self_agg: fake_agg(i),
                },
            );
            u.tile_last_use.insert(code, i);
            // simule l'index by_id des étoiles réelles
            if i % 4 == 0 {
                u.by_id.insert(i / 2, ([0.0; 3], format!("r{i}")));
                u.star_refs.insert(i / 2, 2); // vit dans deux tuiles
            }
        }
        assert_eq!(u.tiles.len(), 8);
        u.evict_cpu_tiles_with(4);
        assert_eq!(u.tiles.len(), 4, "bornée à la limite");
        // les 4 plus récentes (i = 4..7) survivent
        for i in 4..8u64 {
            assert!(
                u.tiles.contains_key(&NodeCode { depth: 2, code: i }),
                "tuile {i} gardée"
            );
        }
        // étoile id 0 vitait dans les tuiles 0 et 2... retire les deux et
        // reste vivante dans la tuile 4 (refcount 2 → 1) : by_id conservé
        assert!(u.by_id.contains_key(&0), "étoile encore vivante ailleurs");
        assert!(!u.tiles.contains_key(&NodeCode { depth: 2, code: 0 }));
    }

    fn fake_star(id: u64) -> WireStar {
        WireStar {
            id,
            pos: [0.0; 3],
            size: 1.0,
            color: 0xFFFFFFFF,
            pulse: 0.0,
            intensity: 1.0,
            lang: 0,
            stars_log: 0,
            community: 0,
            flags: 0,
            _pad: [0; 5],
        }
    }

    fn fake_agg(code: u64) -> WireAgg {
        WireAgg {
            code,
            count: 1,
            centroid: [0.0; 3],
            size: 1.0,
            color: 0xFF8A8F98,
            activity: 0.0,
            flags: 0,
            _pad: [0; 3],
        }
    }
}
