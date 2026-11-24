//! # Données synthétiques de test du moteur graphique
//!
//! ⚠️ Ces données sont **synthétiques** : elles servent uniquement à tester
//! le moteur de rendu (LOD, culling, picking, bloom) avant l'intégration des
//! vraies données GitHub. Elles sont clairement identifiées comme telles
//! (`UniverseMeta.source = "SYNTHETIC TEST DATA"`) et ne sont jamais
//! présentées comme des statistiques GitHub.

use glam::DVec3;
use gu_data_model::wire::{RegionTile, WireAgg, WireLink, WireStar};
use gu_data_model::{StarFlags, UniverseMeta};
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

/// Génère `n` étoiles réparties en galaxies spirales synthétiques.
pub fn generate(n: usize, seed: u64) -> Vec<(u64, [f64; 3], WireStar)> {
    let n_galaxies = 12;
    let golden = std::f64::consts::PI * (3.0 - 5.0f64.sqrt());
    let mut out = Vec::with_capacity(n);
    let mut id = 1u64;
    for g in 0..n_galaxies {
        let k = g as f64 + 0.5;
        let y = 1.0 - 2.0 * k / n_galaxies as f64;
        let r = (1.0 - y * y).max(0.0).sqrt();
        let theta = golden * g as f64;
        let center = DVec3::new(
            UNIVERSE_HALF_EXTENT * 0.62 * r * theta.cos(),
            UNIVERSE_HALF_EXTENT * 0.62 * y,
            UNIVERSE_HALF_EXTENT * 0.62 * r * theta.sin(),
        );
        let gal_radius = UNIVERSE_HALF_EXTENT * 0.05 * (0.5 + hash01(seed ^ g as u64));
        let per_gal = n / n_galaxies;
        let arms = 2 + (hash64(seed ^ (g as u64) << 8) % 2) as usize;
        for i in 0..per_gal {
            let h = hash64(seed ^ id);
            let t = (i as f64 + 0.5) / per_gal as f64;
            let ang = t * 6.0 + (i % arms) as f64 * std::f64::consts::PI / arms as f64;
            let rad = gal_radius * t.sqrt();
            let pos = center
                + DVec3::new(
                    rad * ang.cos() + (hash01(h) - 0.5) * gal_radius * 0.15,
                    (hash01(h ^ 1) - 0.5) * gal_radius * 0.4,
                    rad * ang.sin() + (hash01(h ^ 2) - 0.5) * gal_radius * 0.15,
                );
            let pop = hash01(h ^ 3); // popularité simulée
            let size = (1.0 + pop.powf(2.5) * 13.0) as f32;
            let langs = ["Rust", "Python", "TypeScript", "Go", "C++", "Java"];
            let lang = langs[(h ^ 4) as usize % langs.len()];
            let c = gu_data_model::language_color(lang);
            let mut flags = StarFlags::NONE;
            if pop > 0.995 {
                flags = StarFlags(flags.bits() | StarFlags::SUPERNOVA.bits() | StarFlags::HALO.bits());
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
                pulse: hash01(h ^ 6) as f32 * 6.2831,
                intensity: (0.12 + pop as f32 * 0.75),
                lang: (h % 6) as u16 + 1,
                stars_log: ((pop * 5.0 * 100.0) as u16).min(700),
                community: (h % 8) as u16, // galaxies synthétiques : identité réelle simulée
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
pub fn build_tiles(n: usize, seed: u64) -> (UniverseMeta, Vec<Vec<u8>>) {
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
    let mut agg_by_code: std::collections::HashMap<NodeCode, WireAgg> = std::collections::HashMap::new();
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
        total_galaxies: 12,
        total_clusters: 0,
        events_window: "none".into(),
        source: "SYNTHETIC TEST DATA (moteur uniquement)".into(),
        universe_half_extent: UNIVERSE_HALF_EXTENT,
        octree_max_depth: depth,
    };
    (meta, tiles)
}
