//! # ClientUniverse — univers côté client (moteur)
//!
//! Stocke les tuiles de région streamées depuis le backend, maintient les
//! requêtes de streaming, produit la traversée LOD (frustum + taille écran)
//! et fait le picking CPU par rayon.
//!
//! Convention des tuiles : `aggs[0]` = agrégat du nœud lui-même (self),
//! `aggs[1..]` = agrégats des enfants. Les étoiles d'une tuile sont les
//! repos du nœud (tuile feuille) ou du sous-arbre (tuile peu profonde).

use glam::{DVec3, Vec3};
use gu_data_model::wire::{RegionTile, WireAgg, WireStar};
use gu_data_model::{GalaxyInfo, RepoId, UniverseMeta};
use gu_renderer::{AggInstGpu, DrawList, LinkDraw, StarDraw, StarInstGpu, MAX_TILE_SLOTS};
use gu_spatial::{screen_size_px, Frustum, NodeCode, Ray, UNIVERSE_HALF_EXTENT};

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
    /// Étoile complète par id dans les tuiles chargées (position MONDE incluse).
    pub fn star_info(&self, id: RepoId) -> Option<(WireStar, [f64; 3])> {
        for t in self.tiles.values() {
            if let Some(s) = t.stars.iter().find(|s| s.id == id) {
                let world = [
                    t.anchor[0] + s.pos[0] as f64,
                    t.anchor[1] + s.pos[1] as f64,
                    t.anchor[2] + s.pos[2] as f64,
                ];
                return Some((s.clone(), world));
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
                if best.map_or(true, |(bs, _)| s.size > bs) {
                    best = Some((s.size, s.id));
                }
            }
        }
        best.map(|(_, id)| id)
    }
}

pub struct ClientUniverse {
    pub meta: Option<UniverseMeta>,
    pub galaxies: Vec<GalaxyInfo>,
    pub tiles: HashMap<NodeCode, Tile>,
    pub slot_of: HashMap<NodeCode, usize>,
    pub free_slots: VecDeque<usize>,
    pub requested: HashSet<NodeCode>,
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
            requested: HashSet::new(),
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
        let code = NodeCode { depth: tile.depth, code: tile.node_code };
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

        self.total_stars_loaded += n;
        self.requested.remove(&code);
        self.tiles.insert(code, Tile {
            code,
            anchor: tile.anchor,
            stars: tile.stars,
            names: tile.names,
            aggs,
            links: tile.links,
            slot: None,
            self_agg,
        });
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
            // éviction LRU : premier slot occupé
            let victim = self.slot_of.iter().next().map(|(c, s)| (*c, *s));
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

    /// Construit les buffers GPU d'une tuile (à appeler après acquire_slot).
    pub fn gpu_buffers(
        &self,
        code: NodeCode,
    ) -> (Vec<StarInstGpu>, Vec<AggInstGpu>, Vec<f32>) {
        let Some(tile) = self.tiles.get(&code) else { return (vec![], vec![], vec![]) };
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
                _pad: [0; 2],
            })
            .collect();
        let aggs: Vec<AggInstGpu> = tile
            .aggs
            .iter()
            .map(|a| AggInstGpu {
                centroid_size: [a.centroid[0], a.centroid[1], a.centroid[2], a.size],
                color: a.color,
                activity: a.activity,
                count_log: (a.count as f32 + 1.0).log10(),
                flags: a.flags as u32,
            })
            .collect();
        // liens : lignes entre étoiles de la tuile (positions relatives à l'ancre)
        let pos_of: HashMap<u64, [f32; 3]> = tile.stars.iter().map(|s| (s.id, s.pos)).collect();
        let mut links = Vec::new();
        for l in &tile.links {
            if let (Some(a), Some(b)) = (pos_of.get(&l.a), pos_of.get(&l.b)) {
                links.extend_from_slice(&[a[0], a[1], a[2], l.weight]);
                links.extend_from_slice(&[b[0], b[1], b[2], l.weight]);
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

        // pile de traversal : (code, parent_slot, index_dans_aggs_parent)
        let mut stack: Vec<(NodeCode, Option<(usize, u32)>)> = vec![(NodeCode::ROOT, None)];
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

            let tile = self.tiles.get(&code);
            match tile {
                None => {
                    // tuile manquante : la demander (si streaming actif)
                    if !self.no_stream
                        && code.depth <= self.stream_max_depth
                        && requested_this_frame < params.max_requests_per_frame
                        && !self.requested.contains(&code)
                    {
                        self.requested.insert(code);
                        requests.push(code);
                        requested_this_frame += 1;
                    }
                    // dessine l'agrégat du parent si disponible
                    if let Some((slot, idx)) = parent_hint {
                        if budget > 0 {
                            draws.agg_draws.push(StarDraw {
                                slot: slot as u32,
                                first_instance: idx,
                                instance_count: 1,
                            });
                            budget -= 1;
                        }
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
                        let blend = smootherstep01((px - params.split_px * 0.75) / (params.split_px * 0.5));
                        draws.slot_fades.push((slot as u32, blend));
                        if budget > 0 {
                            draws.agg_draws.push(StarDraw {
                                slot: slot as u32,
                                first_instance: 0,
                                instance_count: 1,
                            });
                            budget -= 1;
                        }
                        for (i, agg) in t.aggs.iter().enumerate().skip(1) {
                            let child = NodeCode { depth: code.depth + 1, code: agg.code };
                            stack.push((child, Some((slot, i as u32))));
                        }
                    } else {
                        draws.slot_fades.push((slot as u32, 0.0));
                        // dessine l'agrégat self dès qu'il occupe au moins ~1px
                        if px > 1.0 && budget > 0 {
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
                                draws.halo_draws.push(StarDraw {
                                    slot: slot as u32,
                                    first_instance: 0,
                                    instance_count: take,
                                });
                                budget -= take as usize;
                            }
                        }
                        // liens (tuiles profondes uniquement)
                        if !t.links.is_empty() && px > params.split_px * 0.5 && t.slot.is_some() {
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
                            for agg in t.aggs.iter().skip(1) {
                                let child = NodeCode { depth: code.depth + 1, code: agg.code };
                                if !self.tiles.contains_key(&child)
                                    && !self.requested.contains(&child)
                                    && requested_this_frame < params.max_requests_per_frame
                                {
                                    self.requested.insert(child);
                                    requests.push(child);
                                    requested_this_frame += 1;
                                }
                            }
                        }
                    }
                }
            }
        }
        (draws, requests)
    }

    /// Picking CPU : rayon → meilleure étoile (par angle angulaire).

    /// Picking en espace écran : On teste toutes les étoiles affichables de la
    /// frame (à l'exclusion des échantillons de forme) contre le curseur en
    /// pixels ; puis, à défaut, les galaxies (clic sur le disque projeté).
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
    ) -> Option<ScreenPick> {
        let mut best_d2 = PICK_RADIUS_PX * PICK_RADIUS_PX;
        let mut best: Option<(RepoId, [f64; 3], f32, f32)> = None; // id, pos, size bonus, sx
        for tile in self.tiles.values() {
            for s in &tile.stars {
                if s.flags & gu_api_sampled_flag() != 0 {
                    continue; // preview de forme, pas cliquable
                }
                let world = [
                    tile.anchor[0] + s.pos[0] as f64,
                    tile.anchor[1] + s.pos[1] as f64,
                    tile.anchor[2] + s.pos[2] as f64,
                ];
                let rel = (DVec3::from(world) - cam_pos).as_vec3();
                let Some((sx, sy, _)) = gu_spatial::project(rel, view_proj, width, height) else { continue };
                let dx = sx - px;
                let dy = sy - py;
                let d2 = dx * dx + dy * dy;
                if d2 < best_d2 {
                    best_d2 = d2;
                    best = Some((s.id, world, s.size, sx));
                }
            }
        }
        if let Some((id, pos, _, _)) = &best {
            let name = self.by_id.get(id).map(|(_, n)| n.clone()).unwrap_or_default();
            return Some(ScreenPick { kind: 0, id: *id, pos: *pos, radius: 0.0, name, screen: [px, py] });
        }
        // pas d'étoile : teste les galaxies (disque projeté)
        let mut best_g: Option<(usize, [f64; 3], f32, f32)> = None; // idx, centroid, radius, dist
        let mut best_gd = f32::MAX;
        for (gi, g) in self.galaxies.iter().enumerate() {
            let rel = (DVec3::from(g.centroid) - cam_pos).as_vec3();
            let dist = rel.length().max(1.0);
            let screen_r = g.radius as f32 * proj_scale / dist as f32;
            if screen_r < GALAXY_PICK_MIN_PX {
                continue; // galaxie trop petite/lointaine pour être cliquée individuellement
            }
            let Some((sx, sy, _)) = gu_spatial::project(rel, view_proj, width, height) else { continue };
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

    pub fn pick(&self, ray: &Ray, cam_pos: DVec3, fov_y: f32, view_height_px: f32) -> Option<(RepoId, [f64; 3], f64)> {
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
                let size_ang = (s.size as f64 / dist).atan().max(1.5 / view_height_px as f64 / (fov_y as f64 / 2.0).tan());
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
    pub fn label_candidates(
        &self,
        cam_pos: DVec3,
        view_proj: glam::Mat4,
        width: f32,
        height: f32,
        budget: usize,
        proj_scale: f32,
        star_scale: f32,
    ) -> Vec<(RepoId, String, f32, f32, u8)> {
        let mut out: Vec<(RepoId, String, f32, f32, f32, u8)> = Vec::new();
        for tile in self.tiles.values() {
            for (i, s) in tile.stars.iter().enumerate() {
                let world = [
                    tile.anchor[0] + s.pos[0] as f64,
                    tile.anchor[1] + s.pos[1] as f64,
                    tile.anchor[2] + s.pos[2] as f64,
                ];
                if s.flags & gu_api_sampled_flag() != 0 {
                    continue; // échantillon de forme : pas de label
                }
                let rel = (DVec3::from(world) - cam_pos).as_vec3();
                // taille apparente (même calcul que le vertex shader étoiles)
                let dist = rel.length().max(1.0);
                let base_px = (s.size as f32 * star_scale * proj_scale / dist as f32).clamp(1.0, 512.0);
                // sprite cœur/halo visible
                let halo_gate = ((base_px - 2.0) / 4.0).clamp(0.0, 1.0);
                let sprite_px = (base_px * 1.6).max(base_px * (1.6 + 1.2 * halo_gate));
                if sprite_px < 7.0 {
                    continue; // l'étoile n'est pas encore distinguable : pas de label
                }
                if let Some((sx, sy, _z)) = gu_spatial::project(rel, view_proj, width, height) {
                    let name = tile.names.get(i).cloned().unwrap_or_default();
                    if name.is_empty() {
                        continue; // pas de nom disponible à cette profondeur : pas de label
                    }
                    out.push((s.id, name, sx, sy, sprite_px * (0.5 + s.intensity), 0));
                }
            }
        }
        out.sort_by(|a, b| b.4.partial_cmp(&a.4).unwrap_or(std::cmp::Ordering::Equal));
        out.truncate(budget);
        if out.is_empty() {
            // vue éloignée : noms des galaxies visibles à la place
            for g in &self.galaxies {
                let rel = (DVec3::from(g.centroid) - cam_pos).as_vec3();
                let dist = rel.length().max(1.0);
                let screen_r = g.radius as f32 * proj_scale / dist as f32;
                if screen_r < 12.0 || screen_r > width.max(height) * 1.5 {
                    continue;
                }
                if let Some((sx, sy, _z)) = gu_spatial::project(rel, view_proj, width, height) {
                    out.push((g.id as RepoId, g.label.clone(), sx, sy, screen_r, 1));
                }
            }
            out.sort_by(|a, b| b.4.partial_cmp(&a.4).unwrap_or(std::cmp::Ordering::Equal));
            out.truncate(16);
        }
        out.into_iter().map(|(id, n, x, y, _, k)| (id, n, x, y, k)).collect()
    }
}

fn smootherstep01(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}
