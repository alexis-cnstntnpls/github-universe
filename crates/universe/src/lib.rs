//! # gu-universe
//!
//! Construction déterministe de l'univers à partir de métadonnées réelles :
//! 1. **Features** : TF-IDF sur description/README + one-hot langage + topics ;
//! 2. **Similarité** : cosinus sur vecteurs creux via **index inversé**
//!    (`SparseIndex`) — kNN exact en O(NNZ) par requête au lieu du balayage
//!    quadratique O(n²·cos) ;
//! 3. **Graphe kNN** + **propagation d'étiquettes** → communautés (galaxies),
//!    détectées automatiquement (pas de liste statique) ;
//! 4. **k-means** dans chaque communauté → amas stellaires ;
//! 5. **Layout 3D** : galaxies sur sphère de Fibonacci, amas en spirale,
//!    étoiles en phyllotaxe ordonné par similarité au centroïde → positions
//!    **stables** (ancrées sur l'id GitHub, pas sur l'ordre d'ingestion).
//!
//! Les positions produites sont en f64, bornées dans l'octree de l'univers.

use glam::DVec3;
use gu_data_model::{CommunityId, ClusterId, GalaxyShape, Star, StarFlags, VisualProps};
use gu_spatial::UNIVERSE_HALF_EXTENT;
use rand::rngs::StdRng;
use rand::{RngExt, SeedableRng};
use std::collections::{HashMap, HashSet};

pub mod index;
pub use index::SparseIndex;

// ---------------------------------------------------------------------------
// Tokenisation + TF-IDF
// ---------------------------------------------------------------------------

/// Tokenise un texte (minuscules, alphanum, filtre stop-words basique).
pub fn tokenize(text: &str) -> Vec<String> {
    const STOP: &[&str] = &[
        "the", "a", "an", "and", "or", "of", "to", "in", "for", "on", "with", "is", "are", "be",
        "by", "at", "as", "it", "this", "that", "from", "your", "you", "we", "our", "not", "can",
        "using", "use", "used", "via", "based",
    ];
    let mut out = Vec::new();
    let mut cur = String::new();
    for ch in text.chars() {
        if ch.is_alphanumeric() {
            cur.push(ch.to_ascii_lowercase());
        } else if !cur.is_empty() {
            if cur.len() >= 3 && !STOP.contains(&cur.as_str()) {
                out.push(std::mem::take(&mut cur));
            } else {
                cur.clear();
            }
        }
    }
    if cur.len() >= 3 && !STOP.contains(&cur.as_str()) {
        out.push(cur);
    }
    out
}

/// Vecteur creux TF-IDF : (index vocabulaire, poids).
pub type SparseVec = HashMap<u32, f32>;

/// Construit le vocabulaire (tokens les plus fréquents) et les vecteurs TF-IDF.
pub struct Tfidf {
    pub vocab: HashMap<String, u32>,
    pub idf: Vec<f32>,
}

impl Tfidf {
    pub fn build(texts: &[String], vocab_size: usize) -> (Tfidf, Vec<SparseVec>) {
        let mut df: HashMap<String, u32> = HashMap::new();
        let tokenized: Vec<Vec<String>> = texts.iter().map(|t| tokenize(t)).collect();
        for toks in &tokenized {
            let uniq: HashSet<&String> = toks.iter().collect();
            for t in uniq {
                *df.entry(t.clone()).or_insert(0) += 1;
            }
        }
        let n = texts.len().max(1) as f32;
        // garde les tokens présents dans au moins 2 documents et au plus 60% des docs
        let mut items: Vec<(String, u32)> = df
            .into_iter()
            .filter(|(_, c)| *c >= 2 && (*c as f32) < n * 0.6)
            .collect();
        items.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        items.truncate(vocab_size);
        let mut vocab = HashMap::new();
        let mut idf = Vec::with_capacity(items.len());
        for (i, (tok, c)) in items.iter().enumerate() {
            vocab.insert(tok.clone(), i as u32);
            idf.push((n / *c as f32).ln());
        }
        let mut vectors = Vec::with_capacity(tokenized.len());
        for toks in &tokenized {
            let mut tf: HashMap<u32, f32> = HashMap::new();
            for t in toks {
                if let Some(&idx) = vocab.get(t) {
                    *tf.entry(idx).or_insert(0.0) += 1.0;
                }
            }
            let norm = (toks.len().max(1) as f32).sqrt();
            let vec: SparseVec = tf
                .into_iter()
                .map(|(k, v)| (k, (v / norm) * idf[k as usize]))
                .collect();
            vectors.push(vec);
        }
        (Tfidf { vocab, idf }, vectors)
    }
}

/// Cosinus entre deux vecteurs creux.
/// **Déterministe** : les clés sont parcourues dans l'ordre trié pour que la
/// somme flottante soit bit-à-bit reproductible (stabilité des positions).
pub fn cosine(a: &SparseVec, b: &SparseVec) -> f32 {
    let (small, big) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    let mut keys: Vec<u32> = small.keys().copied().collect();
    keys.sort_unstable();
    let mut dot = 0.0f32;
    for k in keys {
        if let Some(w) = big.get(&k) {
            dot += small[&k] * w;
        }
    }
    let mut ka: Vec<u32> = a.keys().copied().collect();
    ka.sort_unstable();
    let na = ka.iter().map(|k| a[k] * a[k]).sum::<f32>().sqrt();
    let mut kb: Vec<u32> = b.keys().copied().collect();
    kb.sort_unstable();
    let nb = kb.iter().map(|k| b[k] * b[k]).sum::<f32>().sqrt();
    if na < 1e-9 || nb < 1e-9 {
        0.0
    } else {
        dot / (na * nb)
    }
}

// ---------------------------------------------------------------------------
// Graphe kNN + communautés
// ---------------------------------------------------------------------------

/// Construit le graphe kNN (k voisins les plus similaires, poids = cosinus).
/// Ne garde que les arêtes au-dessus d'un seuil pour éviter le bruit.
/// Implémentation : index inversé exact `O(NNZ)` par document, parallèle
/// (rayon) — le balayage quadratique `O(n²)` ne passait pas l'échelle au-delà
/// de quelques milliers de repositories.
pub fn knn_graph(vectors: &[SparseVec], k: usize, min_sim: f32) -> Vec<Vec<(u32, f32)>> {
    SparseIndex::build(vectors).knn_graph(k, min_sim)
}

/// Propagation d'étiquettes déterministe (ordre fixe, départage par plus petit label).
/// Renvoie une étiquette par nœud.
pub fn label_propagation(graph: &[Vec<(u32, f32)>], max_iters: usize) -> Vec<u32> {
    let n = graph.len();
    let mut labels: Vec<u32> = (0..n as u32).collect();
    let mut order: Vec<usize> = (0..n).collect();
    // ordre déterministe dépendant du degré (hubs d'abord), puis de l'index
    order.sort_by_key(|&i| (std::cmp::Reverse(graph[i].len()), i));
    for _ in 0..max_iters {
        let mut changed = false;
        for &i in &order {
            if graph[i].is_empty() {
                continue;
            }
            let mut scores: HashMap<u32, f32> = HashMap::new();
            for &(j, w) in &graph[i] {
                *scores.entry(labels[j as usize]).or_insert(0.0) += w;
            }
            // départage déterministe : score max, puis label min
            let best = scores
                .iter()
                .max_by(|a, b| a.1.partial_cmp(b.1).unwrap_or(std::cmp::Ordering::Equal).then(b.0.cmp(a.0)))
                .map(|(l, _)| *l);
            if let Some(b) = best {
                if labels[i] != b {
                    labels[i] = b;
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    labels
}

/// k-means déterministe (init k-means++ avec rng seedé), sur vecteurs creux.
/// Renvoie (assignations, centroïdes).
///
/// Les distances centroides↔corpus passent par l'index inversé (`SparseIndex`
/// local au sous-ensemble) : un passage `O(NNZ)` par centroïde au lieu de n
/// cosinus allouants. Les règles de départage de l'ancienne version sont
/// conservées à l'identique (argmax strict en faveur du plus petit index de
/// centroïde ; rng séquencé pareillement).
pub fn kmeans(vectors: &[&SparseVec], k: usize, iters: usize, seed: u64) -> (Vec<usize>, Vec<SparseVec>) {
    let n = vectors.len();
    if n == 0 {
        return (vec![], vec![]);
    }
    let k = k.max(1).min(n);
    let index = SparseIndex::build_refs(vectors);
    let mut rng = StdRng::seed_from_u64(seed);
    // init k-means++ — `min_dist[i]` = distance minimale de i aux centroïdes
    // déjà choisis (l'ancien fold initialisait à 1.0 = cos-max distance)
    let first = rng.random_range(0..n);
    let mut centroids: Vec<SparseVec> = vec![vectors[first].clone()];
    let mut min_dist: Vec<f32> = vec![1.0; n];
    let mut weights: Vec<f32> = vec![0.0; n];
    while centroids.len() < k {
        let sims = index.sims_vs_query(&centroids[centroids.len() - 1]);
        let mut total = 0.0f32;
        for i in 0..n {
            let d = min_dist[i].min(1.0 - sims[i]);
            min_dist[i] = d;
            let w = d * d;
            weights[i] = w;
            total += w;
        }
        if total < 1e-9 {
            centroids.push(vectors[rng.random_range(0..n)].clone());
            continue;
        }
        let mut x = rng.random::<f32>() * total;
        let mut pick = n - 1;
        for (i, w) in weights.iter().enumerate() {
            x -= w;
            if x <= 0.0 {
                pick = i;
                break;
            }
        }
        centroids.push(vectors[pick].clone());
    }
    let mut assign = vec![0usize; n];
    let mut new_assign = vec![0usize; n];
    let mut best_sims = vec![f32::NEG_INFINITY; n];
    for _ in 0..iters {
        // argmax par document : centroïdes parcourus dans l'ordre, `>` strict
        // → le plus petit index de centroïde gagne les égalités (comme avant)
        best_sims.fill(f32::NEG_INFINITY);
        for (c, cent) in centroids.iter().enumerate() {
            let sims = index.sims_vs_query(cent);
            for i in 0..n {
                if sims[i] > best_sims[i] {
                    best_sims[i] = sims[i];
                    new_assign[i] = c;
                }
            }
        }
        let mut changed = false;
        for i in 0..n {
            if new_assign[i] != assign[i] {
                assign[i] = new_assign[i];
                changed = true;
            }
        }
        // recalcule les centroïdes
        let mut sums: Vec<SparseVec> = vec![HashMap::new(); k];
        let mut counts = vec![0usize; k];
        for (i, v) in vectors.iter().enumerate() {
            let c = assign[i];
            counts[c] += 1;
            for (kk, vv) in v.iter() {
                *sums[c].entry(*kk).or_insert(0.0) += vv;
            }
        }
        for c in 0..k {
            if counts[c] > 0 {
                for v in sums[c].values_mut() {
                    *v /= counts[c] as f32;
                }
                centroids[c] = sums[c].clone();
            }
        }
        if !changed {
            break;
        }
    }
    (assign, centroids)
}

// ---------------------------------------------------------------------------
// Entrée du pipeline de layout
// ---------------------------------------------------------------------------

/// Métadonnées d'entrée d'un repository pour le layout.
#[derive(Debug, Clone)]
pub struct RepoFeatures {
    pub id: u64,
    pub name: String,
    pub text: String,          // description + readme + topics + langage
    pub language: Option<String>,
    pub stars: u64,
    pub forks: u32,
    pub open_issues: u32,
    pub activity: f32,         // 0..1 (événements récents / fenêtre)
    pub growth: f32,           // croissance récente log
    pub events_24h: u64,
    pub stars_gained_24h: i64,
    pub stars_gained_7d: i64,
}

// ---------------------------------------------------------------------------
// Résultat du layout
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct LayoutOutput {
    pub stars: Vec<Star>,
    pub galaxies: Vec<gu_data_model::GalaxyInfo>,
    pub clusters: Vec<gu_data_model::ClusterInfo>,
}

/// Espace de features d'un ensemble de repositories : vecteurs creux TF-IDF
/// (one-hot langage inclus) et index inversé pour la similarité.
pub struct FeatureSpace {
    pub vectors: Vec<SparseVec>,
    pub index: SparseIndex,
}

/// Extrait les features (TF-IDF 4 000 tokens + one-hot langage ×2.5) et
/// construit l'index inversé. Un seul espace partagé entre le graphe de
/// communautés, le k-means et les relations de similarité : le pipeline ne
/// reconstruit JAMAIS deux fois le TF-IDF ni le kNN sur les mêmes données.
pub fn build_feature_space(repos: &[RepoFeatures]) -> FeatureSpace {
    let texts: Vec<String> = repos
        .iter()
        .map(|r| {
            let lang = r.language.clone().unwrap_or_default().replace(' ', "_");
            format!("{} {} {}", r.text, lang, lang) // langage pondéré x2
        })
        .collect();
    let (tfidf, mut vectors) = Tfidf::build(&texts, 4000);
    // ajoute one-hot langage + topics en dimensions dédiées (au-delà du vocab texte)
    let base = tfidf.vocab.len() as u32;
    let mut lang_map: HashMap<String, u32> = HashMap::new();
    for (i, r) in repos.iter().enumerate() {
        if let Some(l) = &r.language {
            let next = base + lang_map.len() as u32;
            let idx = *lang_map.entry(l.clone()).or_insert(next);
            vectors[i].insert(idx, 2.5); // poids fort
        }
    }
    let index = SparseIndex::build(&vectors);
    FeatureSpace { vectors, index }
}

/// Construit l'univers complet. Déterministe pour une même entrée
/// (= features + graphe kNN unique + layout proprement dit).
pub fn layout_universe(repos: &[RepoFeatures]) -> LayoutOutput {
    if repos.is_empty() {
        return LayoutOutput { stars: vec![], galaxies: vec![], clusters: vec![] };
    }
    let space = build_feature_space(repos);
    let graph = space.index.knn_graph(8, 0.08);
    layout_graph(repos, &space, &graph)
}

/// Layout à partir d'un espace de features et d'un graphe kNN DÉJÀ calculés
/// (partagés avec la persistance des relations — pas de double calcul).
pub fn layout_graph(
    repos: &[RepoFeatures],
    space: &FeatureSpace,
    graph: &[Vec<(u32, f32)>],
) -> LayoutOutput {
    let n = repos.len();
    if n == 0 {
        return LayoutOutput { stars: vec![], galaxies: vec![], clusters: vec![] };
    }
    let vectors = &space.vectors;
    // communautés
    let labels = label_propagation(graph, 24);

    // regroupe et renumérote les communautés par taille décroissante
    let mut groups: HashMap<u32, Vec<usize>> = HashMap::new();
    for (i, l) in labels.iter().enumerate() {
        groups.entry(*l).or_default().push(i);
    }
    let mut comms: Vec<(u32, Vec<usize>)> = groups.into_iter().collect();
    // tie-break déterministe sur l'étiquette d'origine
    comms.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then(a.0.cmp(&b.0)));
    // fusionne les micro-communautés (< 0.2% ou < 3 repos) dans la plus grosse
    let big = comms[0].1.len();
    let mut merged: Vec<(CommunityId, Vec<usize>)> = Vec::new();
    for (_lid, members) in comms {
        if members.len() >= 3 && (members.len() as f64) >= (n as f64) * 0.002 {
            merged.push((merged.len() as CommunityId, members));
        } else if !merged.is_empty() {
            let last = merged.last_mut().unwrap();
            last.1.extend(members);
        } else {
            merged.push((0, members));
        }
    }
    let _ = big;

    // 3. galaxies sur sphère de Fibonacci
    let g = merged.len();
    let galaxy_centers = fibonacci_sphere(g, UNIVERSE_HALF_EXTENT * 0.62);

    // 4. par galaxie : k-means → amas, puis layout interne
    let mut stars_out: Vec<Star> = Vec::with_capacity(n);
    let mut galaxies_out = Vec::new();
    let mut clusters_out = Vec::new();
    let mut cluster_id = 0u32;

    for (gi, (cid, members)) in merged.iter().enumerate() {
        let count = members.len();
        let center = galaxy_centers[gi];
        // rayon de galaxie proportionnel à la racine cubique du nombre de repos
        let galaxy_radius = (UNIVERSE_HALF_EXTENT * 0.16) * ((count as f64) / (n as f64)).powf(1.0 / 3.0) * 3.0
            + UNIVERSE_HALF_EXTENT * 0.012;
        let shape = pick_shape(*cid, count);
        let k = ((count as f64).sqrt() / 2.2).ceil().clamp(1.0, 48.0) as usize;
        let sub_vecs: Vec<&SparseVec> = members.iter().map(|&i| &vectors[i]).collect();
        let seed = hash64(repos[members[0]].id);
        let (assign, _centroids) = kmeans(&sub_vecs, k, 30, seed);

        // centroïdes d'amas en spirale autour du centre de galaxie
        let arms = match shape {
            GalaxyShape::Spiral => 3,
            GalaxyShape::Ring => 1,
            _ => 2,
        };
        let mut cluster_groups: HashMap<usize, Vec<usize>> = HashMap::new();
        for (local_i, &c) in assign.iter().enumerate() {
            cluster_groups.entry(c).or_default().push(members[local_i]);
        }
        let mut sorted_clusters: Vec<(usize, Vec<usize>)> = cluster_groups.into_iter().collect();
        sorted_clusters.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then(a.0.cmp(&b.0)));

        // couleur moyenne de la galaxie = couleur du langage dominant
        let lang_counts = dominant_language(repos, members);
        let color = lang_counts
            .first()
            .map(|(l, _)| gu_data_model::language_color(l))
            .unwrap_or([0x8a, 0x8f, 0x98]);
        // keywords = tokens les plus fréquents des membres (hors stop)
        let keywords = top_keywords(repos, members, 6);
        let label = keywords.first().cloned().unwrap_or_else(|| format!("communauté {}", cid));

        let mut galaxy_activity = 0.0f32;
        // base inclinée du disque de la galaxie (attitude 3D déterministe)
        let (eu, ev, en) = galaxy_basis(seed);
        // rang de popularité réelle (stars desc, tie par id) : 0 = populaire
        let mut by_pop: Vec<usize> = members.clone();
        by_pop.sort_by(|&a, &b| {
            repos[b].stars.cmp(&repos[a].stars).then(repos[a].id.cmp(&repos[b].id))
        });
        let mut pop_rank: Vec<f64> = vec![1.0; n];
        for (rank, &ri) in by_pop.iter().enumerate() {
            pop_rank[ri] = (rank as f64 + 0.5) / (count as f64);
        }

        for (ci, (_, cl_members)) in sorted_clusters.iter().enumerate() {
            let m = cl_members.len();
            let arm = ci % arms;
            // centroïde d'amas calculé sur les positions FINALES des étoiles
            let mut acc = DVec3::ZERO;
            let mut cmax = 0.0f64;
            for &ri in cl_members.iter() {
                let id = repos[ri].id;
                let h1 = hash01(id);
                let h2 = hash01(id ^ 0xD1B5_4A32_D192_ED9);
                let u = pop_rank[ri];
                // rayon : concentration du bulbe au bord — la popularité RÉELLE
                // place les grands projets au cœur lumineux de la galaxie
                let r = match shape {
                    GalaxyShape::Ring => galaxy_radius * (0.55 + 0.20 * (h2 - 0.5)),
                    GalaxyShape::Elliptical => galaxy_radius * (0.04 + 0.96 * u.powf(0.75)),
                    GalaxyShape::Cloud | GalaxyShape::Irregular => {
                        galaxy_radius * (0.10 + 0.90 * (h1 * 0.6 + u * 0.4).powf(0.7))
                    }
                    GalaxyShape::Spiral => galaxy_radius * (0.045 + 0.955 * u.powf(0.62)),
                };
                // angle : bras spiral logarithmique porté par l'amas sémantique
                let theta = match shape {
                    GalaxyShape::Spiral => {
                        let wind =
                            2.6 * (r / (0.07 * galaxy_radius)).ln().max(0.0);
                        arm as f64 * (std::f64::consts::TAU / arms as f64)
                            - wind
                            + (h1 - 0.5) * 0.75
                    }
                    _ => std::f64::consts::TAU * h1,
                };
                // épaisseur : disque fin, bulbe central épais
                let bulge = 1.0 + 4.0 * (1.0 - r / galaxy_radius).max(0.0).powi(2);
                let y_scale = match shape {
                    GalaxyShape::Spiral | GalaxyShape::Ring => 0.045,
                    GalaxyShape::Elliptical => 0.42,
                    _ => 0.30,
                };
                let g = ((h1 - 0.5) + (h2 - 0.5)) as f64; // triangulaire
                let h = match shape {
                    GalaxyShape::Elliptical => r * 0.42,
                    _ => galaxy_radius * y_scale * bulge,
                };
                let y = g * h;
                // position finale : disque incliné de la galaxie
                let local = DVec3::new(r * theta.cos(), y, r * theta.sin());
                let pos = center + eu * local.x + en * local.y + ev * local.z;
                let pos_arr = clamp_to_universe(pos);
                let pos_v = DVec3::from(pos_arr);
                acc += pos_v;
                cmax = cmax.max((pos_v - center).length());
                stars_out.push(make_star(&repos[ri], pos_arr, *cid, cluster_id));
            }
            let ccenter = acc / (m as f64).max(1.0);
            let cluster_radius = (cmax * 0.75).max(galaxy_radius * 0.03);
            galaxy_activity += cl_members.iter().map(|&i| repos[i].activity).sum::<f32>();
            clusters_out.push(gu_data_model::ClusterInfo {
                id: cluster_id,
                galaxy: *cid,
                label: keywords.get(ci.min(keywords.len().saturating_sub(1))).cloned().unwrap_or_else(|| format!("amas {cluster_id}")),
                centroid: [ccenter.x, ccenter.y, ccenter.z],
                radius: cluster_radius,
                count: m as u64,
            });
            cluster_id += 1;
        }
        galaxies_out.push(gu_data_model::GalaxyInfo {
            id: *cid,
            label,
            keywords,
            color,
            centroid: [center.x, center.y, center.z],
            radius: galaxy_radius,
            count: count as u64,
            shape,
            activity: (galaxy_activity / count.max(1) as f32).clamp(0.0, 1.0),
            // base réelle du disque où vivent les étoiles ci-dessus :
            // l'impostor lointain s'aligne dessus
            basis: [
                [eu.x, eu.y, eu.z],
                [ev.x, ev.y, ev.z],
                [en.x, en.y, en.z],
            ],
        });
    }

    LayoutOutput { stars: stars_out, galaxies: galaxies_out, clusters: clusters_out }
}

// ---------------------------------------------------------------------------
// Helpers géométriques
// ---------------------------------------------------------------------------

/// Base orthonormale déterministe du disque d'une galaxie (eu, ev dans le
/// plan du disque, en = normale). L'inclinaison propre donne à chaque galaxie
/// son attitude 3D — vue « champ profond ».
pub fn galaxy_basis(seed: u64) -> (DVec3, DVec3, DVec3) {
    let z = 1.0 - 2.0 * hash01(seed);
    let phi = std::f64::consts::TAU * hash01(seed ^ 0x9E3779B97F4A7C15);
    let sr = (1.0 - z * z).max(0.0).sqrt();
    let en = DVec3::new(sr * phi.cos(), sr * phi.sin(), z).normalize();
    let a = if en.x.abs() > 0.8 { DVec3::new(0.0, 1.0, 0.0) } else { DVec3::new(1.0, 0.0, 0.0) };
    let eu = en.cross(a).normalize();
    let ev = en.cross(eu).normalize();
    (eu, ev, en)
}

/// Point i/n sur une sphère de Fibonacci (n points).
pub fn fibonacci_sphere(n: usize, radius: f64) -> Vec<DVec3> {
    let golden = std::f64::consts::PI * (3.0 - 5.0f64.sqrt());
    (0..n.max(1))
        .map(|i| {
            let k = i as f64 + 0.5;
            let y = 1.0 - 2.0 * k / (n.max(1) as f64);
            let r = (1.0 - y * y).max(0.0).sqrt();
            let theta = golden * i as f64;
            DVec3::new(radius * r * theta.cos(), radius * y, radius * r * theta.sin())
        })
        .collect()
}

/// Phyllotaxe 3D déterministe : point rank/total dans une sphère unité.
pub fn phyllotaxis3d(rank: usize, total: usize, seed: u64) -> (f64, f64, f64) {
    let n = total.max(1) as f64;
    let k = rank as f64 + 0.5;
    let golden = std::f64::consts::PI * (3.0 - 5.0f64.sqrt());
    let z = 1.0 - 2.0 * k / n;
    let r = (1.0 - z * z).max(0.0).sqrt();
    let theta = golden * k + hash01(seed) * std::f64::consts::TAU;
    // rayon racine cubique pour répartir le volume
    let rad = (k / n).powf(1.0 / 3.0);
    (rad * r * theta.cos(), rad * z, rad * r * theta.sin())
}

fn hash64(x: u64) -> u64 {
    let mut h = x ^ 0x9E3779B97F4A7C15;
    h = (h ^ (h >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
    h = (h ^ (h >> 27)).wrapping_mul(0x94D049BB133111EB);
    h ^ (h >> 31)
}

fn hash01(x: u64) -> f64 {
    (hash64(x) >> 11) as f64 / (1u64 << 53) as f64
}

fn pick_shape(id: CommunityId, count: usize) -> GalaxyShape {
    use GalaxyShape::*;
    let h = hash64(id as u64 + 777);
    match h % 5 {
        0 if count > 400 => Spiral,
        1 if count > 200 => Ring,
        2 => Elliptical,
        3 if count < 60 => Cloud,
        _ => Irregular,
    }
}

fn clamp_to_universe(p: DVec3) -> [f64; 3] {
    let h = UNIVERSE_HALF_EXTENT * 0.999;
    [p.x.clamp(-h, h), p.y.clamp(-h, h), p.z.clamp(-h, h)]
}

fn dominant_language(repos: &[RepoFeatures], members: &[usize]) -> Vec<(String, u64)> {
    let mut counts: HashMap<String, u64> = HashMap::new();
    for &i in members {
        if let Some(l) = &repos[i].language {
            *counts.entry(l.clone()).or_insert(0) += 1 + repos[i].stars.min(1000) / 100;
        }
    }
    let mut v: Vec<(String, u64)> = counts.into_iter().collect();
    v.sort_by(|a, b| b.1.cmp(&a.1));
    v
}

fn top_keywords(repos: &[RepoFeatures], members: &[usize], k: usize) -> Vec<String> {
    let mut counts: HashMap<String, f32> = HashMap::new();
    for &i in members {
        for t in tokenize(&repos[i].text) {
            *counts.entry(t).or_insert(0.0) += 1.0 + (repos[i].stars.min(10000) as f32 / 1000.0);
        }
    }
    let mut v: Vec<(String, f32)> = counts.into_iter().collect();
    v.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal).then(a.0.cmp(&b.0)));
    v.truncate(k);
    v.into_iter().map(|(t, _)| t).collect()
}

/// Construit l'étoile (propriétés visuelles dérivées des métriques réelles).
pub fn make_star(r: &RepoFeatures, pos: [f64; 3], community: CommunityId, cluster: ClusterId) -> Star {
    // taille : échelle logarithmique de la popularité historique
    let size = (1.0 + (r.stars as f64 + 1.0).log10() * 2.2).min(14.0) as f32;
    let color_rgb = r.language.as_deref().map(gu_data_model::language_color).unwrap_or([0x8a, 0x8f, 0x98]);
    // luminosité : croissance récente (log), clampée
    let intensity = (0.15 + r.growth.clamp(0.0, 6.0) * 0.16).min(1.2);
    // pulsation : activité récente
    let pulse = (r.activity * std::f32::consts::TAU) % std::f32::consts::TAU;
    // Drapeaux dérivés des MÉTRIQUES RÉELLES (seuils calibrés fenêtre GH Archive 28 h) :
    // SUPERNOVA +20 ★/7j — COMET ≥25 événements/24 h — PULSING activité > 0.30 —
    // HALO ≥20 k ★ — HUB ≥2 k forks.
    let mut flags = StarFlags::NONE;
    if r.stars_gained_7d > 20 {
        flags = StarFlags(flags.bits() | StarFlags::SUPERNOVA.bits());
    }
    if r.events_24h >= 25 {
        flags = StarFlags(flags.bits() | StarFlags::COMET.bits());
    }
    if r.activity > 0.30 {
        flags = StarFlags(flags.bits() | StarFlags::PULSING.bits());
    }
    if r.stars >= 20_000 || r.forks >= 8_000 {
        flags = StarFlags(flags.bits() | StarFlags::HALO.bits());
    }
    if r.forks >= 2_000 {
        flags = StarFlags(flags.bits() | StarFlags::HUB.bits());
    }
    Star {
        id: r.id,
        name: r.name.clone(),
        pos,
        visual: VisualProps {
            size,
            color: [color_rgb[0], color_rgb[1], color_rgb[2], 255],
            intensity,
            pulse,
            flags,
        },
        stars: r.stars,
        forks: r.forks,
        open_issues: r.open_issues,
        activity: r.activity,
        growth: r.growth,
        language: r.language.clone(),
        community,
        cluster,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synth_repos() -> Vec<RepoFeatures> {
        // 3 blobs thématiques bien séparés
        let themes = [
            "machine learning neural network deep learning training model gpu pytorch tensor",
            "react component ui frontend css html web interface button browser vite webpack",
            "database sql postgres query index transaction acid storage engine disk cache",
        ];
        let mut repos = Vec::new();
        let mut id = 1u64;
        for (ti, theme) in themes.iter().enumerate() {
            for j in 0..40 {
                let text = format!("{theme} variant {j} example {ti}");
                repos.push(RepoFeatures {
                    id,
                    name: format!("org{ti}/repo{j}"),
                    text,
                    language: Some(match ti { 0 => "Python", 1 => "TypeScript", _ => "Rust" }.into()),
                    stars: (j as u64 * 37 + ti as u64 * 1000) % 90000,
                    forks: j as u32 * 3,
                    open_issues: j as u32,
                    activity: (j as f32) / 40.0,
                    growth: (j as f32) / 20.0,
                    events_24h: j as u64 * 5,
                    stars_gained_24h: j as i64,
                    stars_gained_7d: if j > 35 { 5000 } else { 1 },
                });
                id += 1;
            }
        }
        repos
    }

    #[test]
    fn tokenize_filters_stopwords() {
        let t = tokenize("The quick brown fox and the lazy dog");
        assert!(t.contains(&"quick".to_string()));
        assert!(!t.contains(&"the".to_string()));
        assert!(!t.contains(&"and".to_string()));
    }

    #[test]
    fn cosine_basic() {
        let mut a = HashMap::new();
        a.insert(0u32, 1.0f32);
        a.insert(1, 1.0);
        let mut b = HashMap::new();
        b.insert(0u32, 1.0f32);
        b.insert(2, 1.0);
        assert!((cosine(&a, &b) - 0.5).abs() < 1e-6);
        assert_eq!(cosine(&a, &HashMap::new()), 0.0);
    }

    #[test]
    fn communities_recover_three_blobs() {
        let repos = synth_repos();
        let texts: Vec<String> = repos.iter().map(|r| r.text.clone()).collect();
        let (_tf, vectors) = Tfidf::build(&texts, 500);
        let graph = knn_graph(&vectors, 6, 0.05);
        let labels = label_propagation(&graph, 20);
        // au moins 2 communautés distinctes
        let uniq: HashSet<u32> = labels.iter().cloned().collect();
        assert!(uniq.len() >= 2, "communautés: {uniq:?}");
        // les repos d'un même blob doivent majoritairement partager une étiquette
        for blob in 0..3 {
            let ls: HashSet<u32> = labels[blob * 40..(blob + 1) * 40].iter().cloned().collect();
            assert!(ls.len() <= 2, "blob {blob} trop dispersé: {ls:?}");
        }
    }

    #[test]
    fn layout_is_deterministic_and_bounded() {
        let repos = synth_repos();
        let out1 = layout_universe(&repos);
        let out2 = layout_universe(&repos);
        assert_eq!(out1.stars.len(), repos.len());
        for (a, b) in out1.stars.iter().zip(&out2.stars) {
            assert_eq!(a.pos, b.pos, "position instable pour {}", a.name);
        }
        let h = UNIVERSE_HALF_EXTENT;
        for s in &out1.stars {
            for c in s.pos {
                assert!(c.abs() <= h, "hors bornes: {:?}", s.pos);
            }
        }
        assert!(!out1.galaxies.is_empty());
        // tailles log-bornées
        for s in &out1.stars {
            assert!(s.visual.size >= 1.0 && s.visual.size <= 14.0);
        }
    }

    #[test]
    fn kmeans_separates_two_clusters() {
        let mut a = HashMap::new();
        a.insert(0u32, 1.0f32);
        let mut b = HashMap::new();
        b.insert(1u32, 1.0f32);
        let vecs: Vec<&SparseVec> = vec![&a, &a, &a, &b, &b, &b];
        let (assign, _) = kmeans(&vecs, 2, 10, 42);
        assert_eq!(assign[0], assign[1]);
        assert_eq!(assign[3], assign[4]);
        assert_ne!(assign[0], assign[3]);
    }

    #[test]
    fn layout_graph_reutilise_le_meme_graphe_que_layout_universe() {
        // le pipeline persiste les relations depuis LE MÊME graphe que celui
        // des communautés : layout_graph doit accepter un graphe externe et
        // produire exactement le même résultat que layout_universe.
        let repos = synth_repos();
        let space = build_feature_space(&repos);
        let graph = space.index.knn_graph(8, 0.08);
        let via_split = layout_graph(&repos, &space, &graph);
        let direct = layout_universe(&repos);
        for (a, b) in via_split.stars.iter().zip(&direct.stars) {
            assert_eq!(a.id, b.id);
            assert_eq!(a.pos, b.pos, "position différente entre les deux chemins");
            assert_eq!(a.community, b.community);
        }
        assert_eq!(via_split.galaxies.len(), direct.galaxies.len());
    }
}
