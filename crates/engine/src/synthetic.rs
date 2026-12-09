//! # Données synthétiques de test du moteur graphique
//!
//! ⚠️ Ces données sont **synthétiques** : elles servent uniquement à tester
//! le moteur de rendu (LOD, culling, picking, bloom) avant l'intégration des
//! vraies données GitHub. Elles sont clairement identifiées comme telles
//! (`UniverseMeta.source = "SYNTHETIC TEST DATA"`) et ne sont jamais
//! présentées comme des statistiques GitHub.

use glam::DVec3;
use gu_data_model::wire::{RegionTile, WireAgg, WireLink, WireStar};
use gu_data_model::{GalaxyInfo, GalaxyShape, StarFlags, UniverseMeta};
use gu_spatial::{NodeCode, UNIVERSE_HALF_EXTENT};

fn hash64(mut x: u64) -> u64 {
    x ^= 0x9E3779B97F4A7C15;
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D049BB133111EB);
    x ^ (x >> 31)
}

fn hash01(x: u64) -> f64 {
    (hash64(x) >> 11) as f64 / (1u64 << 53) as f64
}

const N_GALAXIES: usize = 12;

const GALAXY_NAMES: [&str; N_GALAXIES] = [
    "Rust Systems",
    "Python & AI",
    "TypeScript Web",
    "Cloud Native",
    "Data Engineering",
    "Mobile",
    "Game Development",
    "Security",
    "DevOps",
    "Scientific Computing",
    "Developer Tools",
    "Creative Coding",
];

const GALAXY_LANGS: [&str; N_GALAXIES] = [
    "Rust",
    "Python",
    "TypeScript",
    "Go",
    "Python",
    "Kotlin",
    "C++",
    "Rust",
    "Go",
    "Julia",
    "C++",
    "JavaScript",
];

/// Catalogue partagé par les étoiles, les impostors lointains et les labels.
/// Chaque disque est tangent à la sphère globale, ce qui donne douze
/// orientations réellement tridimensionnelles au lieu de douze nuages plats.
pub fn galaxies(seed: u64, total_stars: usize) -> Vec<GalaxyInfo> {
    let golden = std::f64::consts::PI * (3.0 - 5.0f64.sqrt());
    (0..N_GALAXIES)
        .map(|g| {
            let k = g as f64 + 0.5;
            let y = 1.0 - 2.0 * k / N_GALAXIES as f64;
            let r = (1.0 - y * y).max(0.0).sqrt();
            let theta = golden * g as f64;
            let center = DVec3::new(
                UNIVERSE_HALF_EXTENT * 0.80 * r * theta.cos(),
                UNIVERSE_HALF_EXTENT * 0.80 * y,
                UNIVERSE_HALF_EXTENT * 0.80 * r * theta.sin(),
            );
            let normal = center.normalize_or_zero();
            let reference = if normal.y.abs() < 0.82 {
                DVec3::Y
            } else {
                DVec3::X
            };
            let eu = reference.cross(normal).normalize_or_zero();
            let ev = normal.cross(eu).normalize_or_zero();
            let radius = 150_000.0 * (0.72 + hash01(seed ^ g as u64) * 0.46);
            let lang = GALAXY_LANGS[g];
            let shape = match g % 6 {
                2 => GalaxyShape::Elliptical,
                5 => GalaxyShape::Ring,
                _ => GalaxyShape::Spiral,
            };
            GalaxyInfo {
                id: g as u32,
                label: GALAXY_NAMES[g].to_string(),
                keywords: vec![lang.to_string(), "synthetic demo".into()],
                color: gu_data_model::language_color(lang),
                centroid: center.to_array(),
                radius,
                count: ((total_stars + N_GALAXIES - 1 - g) / N_GALAXIES) as u64,
                shape,
                activity: 0.48 + hash01(seed ^ (g as u64) << 16) as f32 * 0.42,
                basis: [eu.to_array(), ev.to_array(), normal.to_array()],
            }
        })
        .collect()
}

/// Génère `n` étoiles réparties dans les bras des galaxies synthétiques.
pub fn generate(n: usize, seed: u64) -> Vec<(u64, [f64; 3], WireStar)> {
    let galaxy_catalog = galaxies(seed, n);
    let mut out = Vec::with_capacity(n);
    let mut id = 1u64;
    for (g, galaxy) in galaxy_catalog.iter().enumerate() {
        let center = DVec3::from_array(galaxy.centroid);
        let eu = DVec3::from_array(galaxy.basis[0]);
        let ev = DVec3::from_array(galaxy.basis[1]);
        let normal = DVec3::from_array(galaxy.basis[2]);
        let gal_radius = galaxy.radius;
        let per_gal = (n + N_GALAXIES - 1 - g) / N_GALAXIES;
        let arms = 2 + (hash64(seed ^ (g as u64) << 8) % 2) as usize;
        for i in 0..per_gal {
            let h = hash64(seed ^ id);
            let t = (i as f64 + 0.5) / per_gal as f64;
            let (radial, ang, flatten, thickness_scale) = match galaxy.shape {
                GalaxyShape::Elliptical => {
                    let radial = 0.03 + t.sqrt() * 0.82;
                    let ang = i as f64 * 2.399_963_229_728_653 + (hash01(h) - 0.5) * 0.18;
                    (radial, ang, 0.62, 0.10)
                }
                GalaxyShape::Ring => {
                    let radial = 0.54 + (hash01(h ^ 9) - 0.5) * 0.22;
                    let ang = std::f64::consts::TAU * t + (hash01(h) - 0.5) * 0.14;
                    (radial, ang, 0.86, 0.055)
                }
                _ => {
                    let bulge = hash01(h ^ 7) < 0.16;
                    let radial = if bulge {
                        0.04 + t * 0.24
                    } else {
                        0.12 + t.sqrt() * 0.82
                    };
                    let arm_phase = (i % arms) as f64 * std::f64::consts::TAU / arms as f64;
                    let arm_jitter = (hash01(h) - 0.5) * (0.18 + 0.22 * radial);
                    let ang = arm_phase - 1.55 * (radial.max(0.07) / 0.07).ln() + arm_jitter;
                    (radial, ang, 1.0, 0.055)
                }
            };
            let rad = gal_radius * radial * (0.92 + hash01(h ^ 2) * 0.13);
            let thickness =
                (hash01(h ^ 1) - 0.5) * gal_radius * thickness_scale * (1.0 - radial * 0.35);
            let pos = center
                + eu * (rad * ang.cos())
                + ev * (rad * ang.sin() * flatten)
                + normal * thickness;
            let pop = hash01(h ^ 3); // popularité simulée
            let size = (1.0 + pop.powf(2.5) * 13.0) as f32;
            let langs = ["Rust", "Python", "TypeScript", "Go", "C++", "Java"];
            let lang = if hash01(h ^ 4) < 0.72 {
                GALAXY_LANGS[g]
            } else {
                langs[(h ^ 4) as usize % langs.len()]
            };
            let c = gu_data_model::language_color(lang);
            let mut flags = StarFlags::NONE;
            if pop > 0.995 {
                flags =
                    StarFlags(flags.bits() | StarFlags::SUPERNOVA.bits() | StarFlags::HALO.bits());
            } else if pop > 0.97 {
                flags = StarFlags(flags.bits() | StarFlags::HALO.bits());
            }
            if hash01(h ^ 5) > 0.8 {
                flags = StarFlags(flags.bits() | StarFlags::PULSING.bits());
            }
            let ws = WireStar {
                id,
                pos: [0.0; 3], // rempli plus bas (relatif à l'ancre)
                size,
                color: u32::from_le_bytes([c[0], c[1], c[2], 255]),
                pulse: hash01(h ^ 6) as f32 * std::f32::consts::TAU,
                intensity: (0.12 + pop as f32 * 0.75),
                lang: (h % 6) as u16 + 1,
                stars_log: ((pop * 5.0 * 100.0) as u16).min(700),
                community: g as u16,
                flags: flags.bits(),
                _pad: [0; 5],
            };
            out.push((id, [pos.x, pos.y, pos.z], ws));
            id += 1;
        }
    }
    out
}

/// Construit les tuiles synthétiques (octree de profondeur 3) prêtes à ingérer.
pub fn build_tiles(n: usize, seed: u64) -> (UniverseMeta, Vec<GalaxyInfo>, Vec<Vec<u8>>) {
    let galaxies = galaxies(seed, n);
    let stars = generate(n, seed);
    let depth = 3u8;
    let mut tiles: Vec<Vec<u8>> = Vec::new();

    // regroupe les étoiles par nœud de profondeur `depth`
    let mut buckets: std::collections::HashMap<NodeCode, Vec<(u64, [f64; 3], WireStar)>> =
        std::collections::HashMap::new();
    for (id, pos, ws) in stars {
        let mut code = NodeCode::ROOT;
        for _ in 0..depth {
            code = code.child(code.child_index_of(pos));
        }
        buckets.entry(code).or_default().push((id, pos, ws));
    }

    // construit les tuiles feuilles + agrégats remontants
    let mut agg_by_code: std::collections::HashMap<NodeCode, WireAgg> =
        std::collections::HashMap::new();
    // feuilles
    for (code, items) in &buckets {
        let anchor = code.center();
        let mut wstars = Vec::with_capacity(items.len());
        let mut names = Vec::with_capacity(items.len());
        let mut c = [0f64; 3];
        let mut col = [0u64; 3];
        let mut act = 0f64;
        for (id, pos, ws) in items {
            let rel = [
                (pos[0] - anchor[0]) as f32,
                (pos[1] - anchor[1]) as f32,
                (pos[2] - anchor[2]) as f32,
            ];
            c[0] += rel[0] as f64;
            c[1] += rel[1] as f64;
            c[2] += rel[2] as f64;
            col[0] += (ws.color & 255) as u64;
            col[1] += ((ws.color >> 8) & 255) as u64;
            col[2] += ((ws.color >> 16) & 255) as u64;
            act += ws.intensity as f64;
            names.push(format!("synthetic/repo-{id}"));
            wstars.push(WireStar { pos: rel, ..*ws });
        }
        let m = items.len();
        let nf = m.max(1) as f64;
        let self_agg = WireAgg {
            code: code.code,
            count: m as u32,
            centroid: [(c[0] / nf) as f32, (c[1] / nf) as f32, (c[2] / nf) as f32],
            size: code.half_size() as f32,
            color: (((col[2] / m.max(1) as u64) as u32) << 16)
                | (((col[1] / m.max(1) as u64) as u32) << 8)
                | ((col[0] / m.max(1) as u64) as u32)
                | (255u32 << 24),
            activity: (act / nf) as f32,
            flags: 0,
            _pad: [0; 3],
        };
        agg_by_code.insert(*code, self_agg);
        // liens synthétiques : chaque étoile reliée à ses 2 plus proches
        // voisines de la tuile (topologie réaliste pour tester les relations,
        // les systèmes planétaires et le rendu des liens).
        let mut links = Vec::new();
        if items.len() > 1 {
            for (i, (ida, posa, _)) in items.iter().enumerate() {
                let mut by_dist: Vec<(f64, u64)> = items
                    .iter()
                    .enumerate()
                    .filter(|(j, _)| *j != i)
                    .map(|(_, (idb, posb, _))| {
                        let d = (posa[0] - posb[0]).powi(2)
                            + (posa[1] - posb[1]).powi(2)
                            + (posa[2] - posb[2]).powi(2);
                        (d, *idb)
                    })
                    .collect();
                by_dist.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
                for (d, idb) in by_dist.iter().take(2) {
                    links.push(WireLink {
                        a: *ida,
                        b: *idb,
                        weight: (1.0 / (1.0 + d.sqrt() * 0.05)) as f32,
                        _pad: [0; 4],
                    });
                }
            }
        }
        let tile = RegionTile {
            depth: code.depth,
            node_code: code.code,
            anchor,
            stars: wstars,
            aggs: vec![self_agg],
            links,
            names,
        };
        tiles.push(tile.encode());
    }
    // nœuds internes (profondeur 0..3) : self + enfants
    for d in (0..depth).rev() {
        let mut codes: Vec<NodeCode> = agg_by_code
            .keys()
            .copied()
            .filter(|c| c.depth == d + 1)
            .map(|c| c.parent())
            .collect();
        codes.sort();
        codes.dedup();
        for code in codes {
            let anchor = code.center();
            let mut aggs: Vec<WireAgg> = Vec::new();
            let mut count = 0u32;
            let mut c = [0f64; 3];
            let mut col = [0u64; 3];
            let mut act = 0f64;
            for i in 0..8u8 {
                let child = code.child(i);
                if let Some(a) = agg_by_code.get(&child) {
                    aggs.push(*a);
                    count += a.count;
                    c[0] += a.centroid[0] as f64 * a.count as f64;
                    c[1] += a.centroid[1] as f64 * a.count as f64;
                    c[2] += a.centroid[2] as f64 * a.count as f64;
                    col[0] += (a.color & 255) as u64 * a.count as u64;
                    col[1] += ((a.color >> 8) & 255) as u64 * a.count as u64;
                    col[2] += ((a.color >> 16) & 255) as u64 * a.count as u64;
                    act += a.activity as f64 * a.count as f64;
                }
            }
            if aggs.is_empty() {
                continue;
            }
            let nf = count.max(1) as f64;
            let self_agg = WireAgg {
                code: code.code,
                count,
                centroid: [(c[0] / nf) as f32, (c[1] / nf) as f32, (c[2] / nf) as f32],
                size: code.half_size() as f32,
                color: (((col[2] / count.max(1) as u64) as u32) << 16)
                    | (((col[1] / count.max(1) as u64) as u32) << 8)
                    | ((col[0] / count.max(1) as u64) as u32)
                    | (255u32 << 24),
                activity: (act / nf) as f32,
                flags: 0,
                _pad: [0; 3],
            };
            aggs.insert(0, self_agg);
            agg_by_code.insert(code, self_agg);
            let tile = RegionTile {
                depth: code.depth,
                node_code: code.code,
                anchor,
                stars: vec![],
                aggs,
                links: vec![],
                names: vec![],
            };
            tiles.push(tile.encode());
        }
    }

    let meta = UniverseMeta {
        format_version: 1,
        generated_at: String::new(),
        data_freshness: "SYNTHETIC TEST DATA — not GitHub".into(),
        total_repos: n as u64,
        total_stars: n as u64,
        total_galaxies: N_GALAXIES as u32,
        total_clusters: 0,
        events_window: "none".into(),
        source: "SYNTHETIC TEST DATA (moteur uniquement)".into(),
        universe_half_extent: UNIVERSE_HALF_EXTENT,
        octree_max_depth: depth,
    };
    (meta, galaxies, tiles)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthetic_stars_keep_their_galaxy_identity() {
        let stars = generate(127, 42);
        assert_eq!(stars.len(), 127);
        assert!(
            stars
                .iter()
                .all(|(_, _, star)| (star.community as usize) < N_GALAXIES)
        );
        for community in 0..N_GALAXIES {
            assert!(
                stars
                    .iter()
                    .any(|(_, _, star)| star.community as usize == community)
            );
        }
    }

    #[test]
    fn synthetic_catalog_has_named_orthonormal_disks() {
        let catalog = galaxies(7, 6_000);
        assert_eq!(catalog.len(), N_GALAXIES);
        let mut shapes = std::collections::HashSet::new();
        for galaxy in catalog {
            assert!(!galaxy.label.is_empty());
            shapes.insert(match galaxy.shape {
                GalaxyShape::Spiral => 0u8,
                GalaxyShape::Elliptical => 1,
                GalaxyShape::Irregular => 2,
                GalaxyShape::Cloud => 3,
                GalaxyShape::Ring => 4,
            });
            let u = DVec3::from_array(galaxy.basis[0]);
            let v = DVec3::from_array(galaxy.basis[1]);
            let n = DVec3::from_array(galaxy.basis[2]);
            assert!((u.length() - 1.0).abs() < 1e-9);
            assert!((v.length() - 1.0).abs() < 1e-9);
            assert!((n.length() - 1.0).abs() < 1e-9);
            assert!(u.dot(v).abs() < 1e-9);
            assert!(u.dot(n).abs() < 1e-9);
            assert!(v.dot(n).abs() < 1e-9);
        }
        assert!(
            shapes.len() >= 3,
            "la démo doit montrer plusieurs morphologies"
        );
    }
}
