//! # gu-spatial
//!
//! Structures spatiales pour un univers à très grande échelle :
//! - coordonnées monde en **f64**, rendu en positions relatives caméra en f32 ;
//! - octree à codes de Morton (u64, profondeur ≤ 21) ;
//! - frustom + culling de nœuds ;
//! - picking par rayon (CPU, contre l'octree) ;
//! - estimation de taille écran d'un nœud (LOD).

use glam::{DVec3, Mat4, Vec3};

/// Demi-extent de l'univers (cube [-H, H]^3) en unités monde.
pub const UNIVERSE_HALF_EXTENT: f64 = 3_000_000.0;
/// Profondeur maximale de l'octree (21 bits par axe dans un u64 Morton).
pub const MAX_DEPTH: u8 = 21;

// ---------------------------------------------------------------------------
// Morton 3D (jusqu'à 21 bits/axe)
// ---------------------------------------------------------------------------

/// Encode 3 coordonnées entières (0..2^21) en code de Morton u64.
pub fn morton_encode(x: u64, y: u64, z: u64) -> u64 {
    fn spread(v: u64) -> u64 {
        let mut v = v & 0x1F_FFFF; // 21 bits
        v = (v | (v << 32)) & 0x001F_0000_0000_FFFF;
        v = (v | (v << 16)) & 0x001F_0000_FF00_00FF;
        v = (v | (v << 8)) & 0x100F_00F0_0F00_F00F;
        v = (v | (v << 4)) & 0x10C3_0C30_C30C_30C3;
        v = (v | (v << 2)) & 0x1249_2492_4924_9249;
        v
    }
    spread(x) | (spread(y) << 1) | (spread(z) << 2)
}

/// Décode un code de Morton en 3 coordonnées.
pub fn morton_decode(code: u64) -> (u64, u64, u64) {
    fn compact(mut v: u64) -> u64 {
        v &= 0x1249_2492_4924_9249;
        v = (v ^ (v >> 2)) & 0x10C3_0C30_C30C_30C3;
        v = (v ^ (v >> 4)) & 0x100F_00F0_0F00_F00F;
        v = (v ^ (v >> 8)) & 0x001F_0000_FF00_00FF;
        v = (v ^ (v >> 16)) & 0x001F_0000_0000_FFFF;
        v = (v ^ (v >> 32)) & 0x1F_FFFF;
        v
    }
    (compact(code), compact(code >> 1), compact(code >> 2))
}

// ---------------------------------------------------------------------------
// NodeCode : nœud d'octree identifié par (profondeur, code de Morton)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeCode {
    pub depth: u8,
    pub code: u64,
}

impl NodeCode {
    pub const ROOT: NodeCode = NodeCode { depth: 0, code: 0 };

    /// Code du parent (profondeur - 1). Reste root si depth == 0.
    pub fn parent(self) -> NodeCode {
        if self.depth == 0 {
            return self;
        }
        NodeCode {
            depth: self.depth - 1,
            code: self.code >> 3,
        }
    }

    /// Code du i-ème enfant (i in 0..8).
    pub fn child(self, i: u8) -> NodeCode {
        NodeCode {
            depth: self.depth + 1,
            code: (self.code << 3) | (i as u64 & 7),
        }
    }

    /// Index de l'enfant contenant le point (coordonnées grille 21 bits).
    /// Le code stocke les bits hauts de la grille : le nœud de profondeur d
    /// se scinde sur le bit (MAX_DEPTH - 1 - d).
    pub fn child_index_of(self, p: [f64; 3]) -> u8 {
        let g = Self::grid_coords(p);
        let bit = (MAX_DEPTH as usize).saturating_sub(1 + self.depth as usize);
        (((g[2] >> bit) & 1) << 2 | ((g[1] >> bit) & 1) << 1 | ((g[0] >> bit) & 1)) as u8
    }

    /// Convertit un point monde en coordonnées grille 21 bits par axe.
    pub fn grid_coords(p: [f64; 3]) -> [u64; 3] {
        let scale = ((1u64 << 21) - 1) as f64 / (2.0 * UNIVERSE_HALF_EXTENT);
        [
            ((p[0] + UNIVERSE_HALF_EXTENT) * scale).clamp(0.0, ((1u64 << 21) - 1) as f64) as u64,
            ((p[1] + UNIVERSE_HALF_EXTENT) * scale).clamp(0.0, ((1u64 << 21) - 1) as f64) as u64,
            ((p[2] + UNIVERSE_HALF_EXTENT) * scale).clamp(0.0, ((1u64 << 21) - 1) as f64) as u64,
        ]
    }

    /// Centre du nœud en coordonnées monde (f64).
    pub fn center(self) -> [f64; 3] {
        let (mut x, mut y, mut z) = morton_decode(self.code);
        // nombre de bits de décalage restant sous ce nœud
        let remaining = (MAX_DEPTH - self.depth) as u32;
        // position du coin bas du nœud en grille 21 bits, puis centre
        x <<= remaining;
        y <<= remaining;
        z <<= remaining;
        let half_cell = 1u64 << (remaining.saturating_sub(1));
        let to_world = |g: u64| -> f64 {
            (g as f64 + 0.5 * (1u64 << remaining) as f64) / ((1u64 << 21) as f64)
                * 2.0
                * UNIVERSE_HALF_EXTENT
                - UNIVERSE_HALF_EXTENT
        };
        let _ = half_cell;
        [to_world(x), to_world(y), to_world(z)]
    }

    /// Demi-taille du nœud en unités monde.
    pub fn half_size(self) -> f64 {
        UNIVERSE_HALF_EXTENT / (1u64 << self.depth.min(MAX_DEPTH) as usize) as f64
    }
}

// ---------------------------------------------------------------------------
// AABB f64 + Frustum
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Aabb {
    pub min: DVec3,
    pub max: DVec3,
}

impl Aabb {
    pub fn new(min: DVec3, max: DVec3) -> Self {
        Self { min, max }
    }
    pub fn from_center_half(center: [f64; 3], half: f64) -> Self {
        let c = DVec3::from(center);
        Self {
            min: c - DVec3::splat(half),
            max: c + DVec3::splat(half),
        }
    }
    pub fn contains(&self, p: DVec3) -> bool {
        p.x >= self.min.x
            && p.x <= self.max.x
            && p.y >= self.min.y
            && p.y <= self.max.y
            && p.z >= self.min.z
            && p.z <= self.max.z
    }
    pub fn intersects(&self, other: &Aabb) -> bool {
        self.min.x <= other.max.x
            && self.max.x >= other.min.x
            && self.min.y <= other.max.y
            && self.max.y >= other.min.y
            && self.min.z <= other.max.z
            && self.max.z >= other.min.z
    }
    /// Rayon du sphère circonscrite (centre = centre de la boîte).
    pub fn bounding_sphere(&self) -> (DVec3, f64) {
        let c = (self.min + self.max) * 0.5;
        (c, (self.max - self.min).length() * 0.5)
    }
}

/// Plan du frustum : `n . p + d >= 0` pour l'intérieur.
#[derive(Debug, Clone, Copy)]
pub struct Plane {
    pub n: Vec3,
    pub d: f32,
}

#[derive(Debug, Clone, Copy)]
pub struct Frustum {
    pub planes: [Plane; 6],
}

impl Frustum {
    /// Extrait les 6 plans depuis une matrice view-projection (colonne-major glam).
    pub fn from_view_proj(vp: Mat4) -> Self {
        let m = vp.to_cols_array_2d(); // m[col][row]
        let row = |r: usize| Vec3::new(m[0][r], m[1][r], m[2][r]).extend(m[3][r]);
        // convention WebGPU/DirectX (Z NDC dans [0,1]) :
        // gauche/droite/haut/bas = rangée 3 ± rangée i ; près = rangée 2 ; loin = rangée 3 - rangée 2
        let planes = [
            row(3) + row(0), // gauche
            row(3) - row(0), // droite
            row(3) + row(1), // bas
            row(3) - row(1), // haut
            row(2),          // près (z_clip >= 0)
            row(3) - row(2), // loin (z_clip <= w)
        ];
        let mut out = [Plane {
            n: Vec3::ZERO,
            d: 0.0,
        }; 6];
        for (i, p) in planes.iter().enumerate() {
            let len = p.truncate().length();
            if len > 1e-12 {
                out[i] = Plane {
                    n: p.truncate() / len,
                    d: p.w / len,
                };
            }
        }
        Frustum { planes: out }
    }

    /// Vrai si la sphère (centre, rayon) intersecte le frustum.
    pub fn sphere_visible(&self, center: Vec3, radius: f32) -> bool {
        for p in &self.planes {
            if p.n.dot(center) + p.d < -radius {
                return false;
            }
        }
        true
    }

    /// Vrai si la AABB (en coordonnées relatives caméra, f32) intersecte le frustum.
    pub fn aabb_visible(&self, min: Vec3, max: Vec3) -> bool {
        for p in &self.planes {
            // sommet positif (p-vertex)
            let px = if p.n.x >= 0.0 { max.x } else { min.x };
            let py = if p.n.y >= 0.0 { max.y } else { min.y };
            let pz = if p.n.z >= 0.0 { max.z } else { min.z };
            if p.n.x * px + p.n.y * py + p.n.z * pz + p.d < 0.0 {
                return false;
            }
        }
        true
    }
}

// ---------------------------------------------------------------------------
// Rayon + picking
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
pub struct Ray {
    pub origin: DVec3,
    pub dir: DVec3, // normalisé
}

impl Ray {
    pub fn new(origin: DVec3, dir: DVec3) -> Self {
        Self {
            origin,
            dir: dir.normalize(),
        }
    }

    /// Test slab contre une AABB ; renvoie Some(t) du point d'entrée si touchée.
    pub fn hit_aabb(&self, aabb: &Aabb) -> Option<f64> {
        let mut tmin = f64::NEG_INFINITY;
        let mut tmax = f64::INFINITY;
        for i in 0..3 {
            let o = self.origin[i];
            let d = self.dir[i];
            let (mn, mx) = (aabb.min[i], aabb.max[i]);
            if d.abs() < 1e-12 {
                if o < mn || o > mx {
                    return None;
                }
            } else {
                let inv = 1.0 / d;
                let mut t0 = (mn - o) * inv;
                let mut t1 = (mx - o) * inv;
                if t0 > t1 {
                    std::mem::swap(&mut t0, &mut t1);
                }
                tmin = tmin.max(t0);
                tmax = tmax.min(t1);
                if tmin > tmax {
                    return None;
                }
            }
        }
        if tmax < 0.0 {
            return None;
        }
        Some(if tmin > 0.0 { tmin } else { 0.0 })
    }

    /// Distance angulaire (cos) entre le rayon et un point vu depuis l'origine.
    pub fn angular_cos_to(&self, p: DVec3) -> f64 {
        let v = (p - self.origin).normalize_or_zero();
        if v.length_squared() < 1e-18 {
            return 1.0;
        }
        self.dir.dot(v).clamp(-1.0, 1.0)
    }
}

// ---------------------------------------------------------------------------
// Octree
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct OctreeNode {
    pub code: NodeCode,
    pub count: u32,
    pub centroid: DVec3,
    pub aabb: Aabb,
    /// Somme des poids (ex: log stars) pour la luminosité agrégée.
    pub weight: f64,
    pub children: Option<Box<[OctreeNode; 8]>>,
    /// (repo_id, index dans le tableau d'entrée) pour les feuilles.
    pub items: Vec<(u64, u32)>,
}

#[derive(Debug, Clone)]
pub struct Octree {
    pub root: OctreeNode,
    pub max_depth: u8,
    pub leaf_capacity: u32,
}

impl Octree {
    /// Construit l'octree à partir de points `(id, pos)`.
    pub fn build(points: &[(u64, [f64; 3])], max_depth: u8, leaf_capacity: u32) -> Self {
        let max_depth = max_depth.min(MAX_DEPTH);
        let mut items: Vec<(u64, u32)> = points
            .iter()
            .enumerate()
            .map(|(i, p)| (p.0, i as u32))
            .collect();
        let root_aabb = Aabb::from_center_half([0.0; 3], UNIVERSE_HALF_EXTENT);
        let mut centroid = DVec3::ZERO;
        let mut weight = 0.0;
        for p in points {
            centroid += DVec3::from(p.1);
        }
        if !points.is_empty() {
            centroid /= points.len() as f64;
        }
        let root = Self::build_node(
            NodeCode::ROOT,
            &mut items,
            points,
            root_aabb,
            max_depth,
            leaf_capacity,
            0,
            &mut weight,
        );
        Octree {
            root,
            max_depth,
            leaf_capacity,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn build_node(
        code: NodeCode,
        items: &mut Vec<(u64, u32)>,
        points: &[(u64, [f64; 3])],
        aabb: Aabb,
        max_depth: u8,
        leaf_capacity: u32,
        depth: u8,
        weight: &mut f64,
    ) -> OctreeNode {
        let count = items.len() as u32;
        let mut centroid = DVec3::ZERO;
        for &(_, i) in items.iter() {
            centroid += DVec3::from(points[i as usize].1);
        }
        if count > 0 {
            centroid /= count as f64;
        }
        *weight = items.len() as f64; // poids = nombre de points (extensible)

        let can_split = depth < max_depth && count > leaf_capacity;
        if !can_split {
            return OctreeNode {
                code,
                count,
                centroid,
                aabb,
                weight: *weight,
                children: None,
                items: std::mem::take(items),
            };
        }

        let c = (aabb.min + aabb.max) * 0.5;
        let h = (aabb.max - aabb.min) * 0.25; // demi-taille des enfants
        let mut buckets: [Vec<(u64, u32)>; 8] = Default::default();
        for &(id, i) in items.iter() {
            let p = DVec3::from(points[i as usize].1);
            let mut idx = 0usize;
            if p.x >= c.x {
                idx |= 1;
            }
            if p.y >= c.y {
                idx |= 2;
            }
            if p.z >= c.z {
                idx |= 4;
            }
            buckets[idx].push((id, i));
        }
        let mut children: Vec<OctreeNode> = Vec::with_capacity(8);
        for i in 0..8 {
            let child_aabb = Aabb::new(
                c - h
                    + DVec3::new(
                        if i & 1 != 0 { h.x } else { -h.x },
                        if i & 2 != 0 { h.y } else { -h.y },
                        if i & 4 != 0 { h.z } else { -h.z },
                    ),
                c + h
                    + DVec3::new(
                        if i & 1 != 0 { h.x } else { -h.x },
                        if i & 2 != 0 { h.y } else { -h.y },
                        if i & 4 != 0 { h.z } else { -h.z },
                    ),
            );
            // note: construction directe min/max ci-dessous (plus clair)
            let mn = DVec3::new(
                if i & 1 != 0 { c.x } else { c.x - 2.0 * h.x },
                if i & 2 != 0 { c.y } else { c.y - 2.0 * h.y },
                if i & 4 != 0 { c.z } else { c.z - 2.0 * h.z },
            );
            let mx = mn + 2.0 * h;
            let _ = child_aabb;
            let mut w = 0.0;
            let child = Self::build_node(
                code.child(i as u8),
                &mut buckets[i],
                points,
                Aabb::new(mn, mx),
                max_depth,
                leaf_capacity,
                depth + 1,
                &mut w,
            );
            children.push(child);
        }
        let arr: Box<[OctreeNode; 8]> = children.try_into().unwrap_or_else(|_| unreachable!());
        OctreeNode {
            code,
            count,
            centroid,
            aabb,
            weight: *weight,
            children: Some(arr),
            items: Vec::new(),
        }
    }

    /// Recherche le nœud par code ; renvoie None si absent.
    pub fn find(&self, code: NodeCode) -> Option<&OctreeNode> {
        let mut node = &self.root;
        if code.depth == 0 {
            return Some(node);
        }
        // Reconstruit le chemin depuis la racine.
        let mut path = code;
        let mut stack = vec![path];
        while path.depth > 0 {
            path = path.parent();
            stack.push(path);
        }
        stack.reverse();
        for seg in &stack[1..] {
            let idx = (seg.code & 7) as usize;
            match &node.children {
                Some(ch) => node = &ch[idx],
                None => return None,
            }
        }
        Some(node)
    }

    /// Itère les nœuds feuilles visibles par le frustum (positions relatives caméra f32).
    pub fn traverse_visible<'a>(
        &'a self,
        frustum: &Frustum,
        cam_pos: DVec3,
        out: &mut Vec<&'a OctreeNode>,
    ) {
        fn rec<'a>(
            node: &'a OctreeNode,
            frustum: &Frustum,
            cam_pos: DVec3,
            out: &mut Vec<&'a OctreeNode>,
        ) {
            let (c, r) = node.aabb.bounding_sphere();
            let rel = (c - cam_pos).as_vec3();
            if !frustum.sphere_visible(rel, r as f32) {
                return;
            }
            match &node.children {
                Some(ch) => {
                    for child in ch.iter() {
                        rec(child, frustum, cam_pos, out);
                    }
                }
                None => out.push(node),
            }
        }
        rec(&self.root, frustum, cam_pos, out);
    }

    /// Picking : rayon → meilleur (id, distance angulaire cos, distance) parmi les feuilles traversées.
    pub fn pick(
        &self,
        ray: &Ray,
        points: &[(u64, [f64; 3])],
        max_radius_world: f64,
    ) -> Option<(u64, f64, f64)> {
        let mut best: Option<(u64, f64, f64)> = None;
        fn rec(
            node: &OctreeNode,
            ray: &Ray,
            points: &[(u64, [f64; 3])],
            max_radius_world: f64,
            best: &mut Option<(u64, f64, f64)>,
        ) {
            if ray.hit_aabb(&node.aabb).is_none() {
                return;
            }
            match &node.children {
                Some(ch) => {
                    for child in ch.iter() {
                        rec(child, ray, points, max_radius_world, best);
                    }
                }
                None => {
                    for &(id, i) in &node.items {
                        let p = DVec3::from(points[i as usize].1);
                        let to = p - ray.origin;
                        let dist = to.length();
                        if dist > max_radius_world * 64.0 {
                            continue;
                        }
                        let cosang = ray.angular_cos_to(p);
                        // critère: angle petit + distance raisonnable
                        let score = cosang - dist / (max_radius_world * 64.0) * 0.001;
                        let better = match &*best {
                            None => true,
                            Some((_, bc, _)) => score > *bc,
                        };
                        if better {
                            *best = Some((id, score, dist));
                        }
                    }
                }
            }
        }
        rec(&self.root, ray, points, max_radius_world, &mut best);
        best
    }
}

/// Convertit une position monde f64 en position relative caméra f32
/// (précision maîtrisée : la composante caméra est soustraite en f64).
#[inline]
pub fn rel_to_camera(world: [f64; 3], cam: DVec3) -> [f32; 3] {
    let r = DVec3::from(world) - cam;
    [r.x as f32, r.y as f32, r.z as f32]
}

/// Projette un point relatif caméra (f32) en coordonnées écran [0..1]² + profondeur.
/// `vp` = view-proj avec caméra à l'origine (translation déjà retirée).
pub fn project(rel: Vec3, vp: Mat4, width: f32, height: f32) -> Option<(f32, f32, f32)> {
    let p = vp.project_point3(rel);
    // convention WebGPU : Z NDC dans [0,1] ; derrière la caméra → w < 0 → z hors [0,1] après division
    if p.z < 0.0 || p.z > 1.0 {
        return None;
    }
    Some((
        (p.x * 0.5 + 0.5) * width,
        (1.0 - (p.y * 0.5 + 0.5)) * height,
        p.z,
    ))
}

/// Taille angulaire approximative (en pixels) d'une sphère de rayon `r` à distance `d`.
pub fn screen_size_px(radius_world: f64, distance: f64, fov_y_rad: f32, height_px: f32) -> f32 {
    if distance <= 1e-9 {
        return f32::INFINITY;
    }
    let r = radius_world / distance;
    let fov = fov_y_rad as f64;
    ((r / (fov / 2.0).tan()) * height_px as f64 * 0.5) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn morton_roundtrip() {
        for (x, y, z) in [
            (0, 0, 0),
            (1, 0, 0),
            (0, 1, 0),
            (0, 0, 1),
            (5, 9, 13),
            ((1 << 20) - 1, 12345, 987654),
        ] {
            let m = morton_encode(x, y, z);
            assert_eq!(morton_decode(m), (x, y, z), "roundtrip {x},{y},{z}");
        }
    }

    #[test]
    fn node_code_children_parent() {
        let root = NodeCode::ROOT;
        let c = root.child(5);
        assert_eq!(c.depth, 1);
        assert_eq!(c.parent(), root);
        assert_eq!(c.child(3).parent(), c);
    }

    #[test]
    fn node_center_root_is_origin() {
        let c = NodeCode::ROOT.center();
        assert!(c[0].abs() < 1.0 && c[1].abs() < 1.0 && c[2].abs() < 1.0);
    }

    #[test]
    fn node_center_within_bounds() {
        let code = NodeCode {
            depth: 10,
            code: 12345,
        };
        let c = code.center();
        for v in c {
            assert!(v.abs() <= UNIVERSE_HALF_EXTENT);
        }
        assert!(code.half_size() > 0.0);
    }

    #[test]
    fn octree_build_and_find() {
        let pts: Vec<(u64, [f64; 3])> = (0..1000)
            .map(|i| {
                let a = i as f64 * 0.01;
                (
                    i,
                    [
                        (a * 1000.0).sin() * 1.5e6,
                        (a * 700.0).cos() * 1.5e6,
                        a * 3000.0 - 1.5e6,
                    ],
                )
            })
            .collect();
        let tree = Octree::build(&pts, 12, 0);
        assert_eq!(tree.root.count, 1000);
        // tous les points retrouvés
        fn count(n: &OctreeNode) -> u32 {
            match &n.children {
                Some(ch) => ch.iter().map(count).sum(),
                None => n.items.len() as u32,
            }
        }
        let total = count(&tree.root);
        assert_eq!(total, 1000);
        // find sur un chemin existant
        let leaf_code = {
            let p = pts[500].1;
            let mut code = NodeCode::ROOT;
            for d in 0..8 {
                code = code.child(code.child_index_of(p));
                let _ = d;
            }
            code
        };
        assert!(tree.find(leaf_code).is_some());
    }

    #[test]
    fn frustum_culling() {
        let proj = glam::camera::rh::proj::directx::perspective(1.0, 1.0, 0.1, 100.0);
        let view =
            glam::camera::rh::view::look_at_mat4(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO, Vec3::Y);
        let f = Frustum::from_view_proj(proj * view);
        // sphère devant la caméra → visible
        assert!(f.sphere_visible(Vec3::new(0.0, 0.0, 0.0), 0.5));
        // sphère derrière → invisible
        assert!(!f.sphere_visible(Vec3::new(0.0, 0.0, 50.0), 0.5));
    }

    #[test]
    fn ray_aabb_hit() {
        let aabb = Aabb::new(DVec3::new(-1.0, -1.0, -1.0), DVec3::new(1.0, 1.0, 1.0));
        let ray = Ray::new(DVec3::new(0.0, 0.0, 5.0), DVec3::new(0.0, 0.0, -1.0));
        assert!(ray.hit_aabb(&aabb).is_some());
        let ray2 = Ray::new(DVec3::new(10.0, 0.0, 5.0), DVec3::new(0.0, 0.0, -1.0));
        assert!(ray2.hit_aabb(&aabb).is_none());
    }

    #[test]
    fn octree_pick_nearest() {
        let pts: Vec<(u64, [f64; 3])> = vec![
            (1, [0.0, 0.0, -100.0]),
            (2, [1.0, 0.0, -100.0]),
            (3, [0.0, 50.0, -100.0]),
        ];
        let tree = Octree::build(&pts, 10, 2);
        let ray = Ray::new(DVec3::ZERO, DVec3::new(0.0, 0.0, -1.0));
        let (id, _, _) = tree.pick(&ray, &pts, 10.0).expect("hit");
        assert_eq!(id, 1);
    }

    #[test]
    fn rel_to_camera_precision() {
        // caméra loin : la soustraction f64 conserve la précision
        let cam = DVec3::new(1.0e6, -2.0e6, 3.0e6);
        let rel = rel_to_camera([1.0e6 + 3.0, -2.0e6 - 4.0, 3.0e6 + 5.0], cam);
        assert!((rel[0] - 3.0).abs() < 1e-4);
        assert!((rel[1] + 4.0).abs() < 1e-4);
        assert!((rel[2] - 5.0).abs() < 1e-4);
    }
}
