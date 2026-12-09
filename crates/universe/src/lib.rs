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
use gu_data_model::{ClusterId, CommunityId, GalaxyShape, Star, StarFlags, VisualProps};
use gu_spatial::UNIVERSE_HALF_EXTENT;
use rand::rngs::StdRng;
use rand::{RngExt, SeedableRng};
use std::collections::{HashMap, HashSet};

pub mod index;
pub use index::SparseIndex;

// ---------------------------------------------------------------------------
// Tokenisation + TF-IDF
// ---------------------------------------------------------------------------

/// Acronymes / noms de langages courts préservés malgré leur taille (< 3) :
/// les laisser filtrer par la règle de longueur détruirait C, Go, R, AI, ML…
/// (audit : « préserver C, C++, C#, Go, R, AI, ML, IoT »).
const PROTECTED_SHORT: &[&str] = &[
    "c", "go", "r", "ai", "ml", "js", "ts", "ui", "ux", "os", "db", "ci", "cd", "io", "ar", "vr",
    "2d", "3d", "gc", "gpt", "llm",
];

/// Termes techniques NON DISCRIMINANTS : fourre-tout GitHub qui polluaient les
/// communautés (galaxies « code », « plus », « https », « awesome »,
/// « learning »…). Ils restent parfaitement autorisés dans les textes — on
/// les ignore simplement comme features et comme étiquettes.
const TECH_STOP: &[&str] = &[
    // web / url
    "http",
    "https",
    "www",
    "com",
    "org",
    // fourre-tout parcours GitHub
    "code",
    "coding",
    "awesome",
    "skills",
    "superpowers",
    "hacktoberfest",
    "plus",
    "list",
    "lists",
    "curated",
    "collection",
    "collections",
    "resource",
    "resources",
    "guide",
    "guides",
    "tutorial",
    "tutorials",
    "course",
    "courses",
    "learning",
    "learn",
    "roadmap",
    "interview",
    "education",
    "study",
    "challenge",
    // boilerplate readme
    "readme",
    "changelog",
    "license",
    "licensed",
    "licence",
    "copyright",
    "spdx",
    "mit",
    "bsd",
    "apache",
    "gpl",
    "mozilla",
    "unlicense",
    "install",
    "installation",
    "installed",
    "getting",
    "started",
    "quickstart",
    "usage",
    "overview",
    "introduction",
    "features",
    "feature",
    "documentation",
    "docs",
    "doc",
    "reference",
    "wiki",
    "faq",
    "example",
    "examples",
    "sample",
    "samples",
    "demo",
    "demos",
    "snippet",
    "snippets",
    "build",
    "building",
    "built",
    "project",
    "projects",
    "repository",
    "repos",
    "repo",
    "opensource",
    "source",
    "contributors",
    "contributing",
    "maintained",
    "maintainers",
    "community",
    "version",
    "release",
    "releases",
    // auto-descriptions trop génériques (X is a library for Y)
    "simple",
    "basic",
    "easy",
    "lightweight",
    "fast",
    "modern",
    "powerful",
    "tool",
    "tools",
    "toolkit",
    "toolbox",
    "library",
    "libraries",
    "framework",
    "frameworks",
    "application",
    "applications",
    "app",
    "apps",
    "software",
    "package",
    "packages",
    "module",
    "engine",
    "platform",
    "solution",
    "general",
    "purpose",
];

/// Tokens de langages / plateformes / protocoles : JAMAIS utilisés comme
/// label de galaxie (un langage ne définit pas un écosystème à lui seul —
/// « deux repos en Python » ne forment pas une communauté « python »).
const LABEL_LANG_STOP: &[&str] = &[
    "python",
    "javascript",
    "typescript",
    "java",
    "go",
    "rust",
    "php",
    "ruby",
    "swift",
    "kotlin",
    "dart",
    "scala",
    "perl",
    "haskell",
    "elixir",
    "erlang",
    "clojure",
    "julia",
    "lua",
    "r",
    "c",
    "cpp",
    "csharp",
    "fsharp",
    "objectivec",
    "html",
    "css",
    "scss",
    "less",
    "shell",
    "bash",
    "zsh",
    "powershell",
    "batch",
    "sql",
    "plsql",
    "wasm",
    "webassembly",
    "windows",
    "macos",
    "linux",
    "ubuntu",
    "debian",
    "android",
    "ios",
    "web",
    "browser",
    "cli",
    "api",
    "rest",
    "http",
    "https",
    "node",
    "nodejs",
    "deno",
    "bun",
    "npm",
    "pip",
    "gem",
];

/// Normalisation AVANT le split alphanumérique : les noms techniques à
/// caractères spéciaux seraient autrement pulvérisés (« C++ » → «c »).
const NORMALIZE_TECH: &[(&str, &str)] = &[
    ("c++", " cpp "),
    ("c#", " csharp "),
    ("f#", " fsharp "),
    ("objective-c", "objectivec "),
    ("node.js", " nodejs "),
    ("next.js", " nextjs "),
    ("nuxt.js", " nuxtjs "),
    ("vue.js", " vuejs "),
    ("react.js", " reactjs "),
    ("three.js", " threejs "),
    ("d3.js", " d3js "),
    ("express.js", " expressjs "),
    ("asp.net", " aspnet "),
];

/// Nettoie un README Markdown pour l'extraction de features : supprime le
/// bruit structurel (badges, fences de code, URLs, tableaux, licences) qui
/// fabrique des « communautés de boilerplate » plutôt que des communautés
/// technologiques. Le CONTENU n'est pas inventé : on ne garde que le texte
/// réel de l'auteur, débarassé de son habillage.
pub fn clean_readme(readme: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut in_fence = false;
    for raw in readme.lines() {
        let t = raw.trim();
        if t.starts_with("```") || t.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence || t.is_empty() {
            continue;
        }
        // badges / images / logos shields.io (lignes de balisage, pas de prose)
        if (t.starts_with("![") || t.starts_with("[![") || t.starts_with("[badge"))
            && (t.contains("http") || t.contains("shields"))
        {
            continue;
        }
        if t.contains("img.shields.io") || t.contains("badge.svg") {
            continue;
        }
        // tableaux markdown
        if t.starts_with('|') {
            continue;
        }
        // html inline (badges alt)
        if t.starts_with('<') && t.contains("http") && t.ends_with('>') {
            continue;
        }
        // blocs de licence / copyright : le MOINTE mention de licence dans
        // une ligne README est du boilerplate juridique, pas une feature
        let low = t.to_lowercase();
        if low.contains("license") || low.contains("licence") || low.contains("copyright") {
            continue;
        }
        let mut l = t.to_string();
        // liens markdown [texte](url) → texte
        loop {
            let Some(start) = l.find('[') else { break };
            let Some(open) = l[start..].find("](") else {
                break;
            };
            let Some(end_rel) = l[start + open + 2..].find(')') else {
                break;
            };
            let text = l[start + 1..start + open].to_string();
            l = format!(
                "{}{}{}",
                &l[..start],
                text,
                &l[start + open + 3 + end_rel..]
            );
            if l.find('[').is_none() {
                break;
            }
        }
        // urls brutes → rien
        l = l
            .split_whitespace()
            .filter(|w| {
                let w = w.trim_matches(|c: char| c.is_ascii_punctuation());
                !(w.starts_with("http://") || w.starts_with("https://") || w.starts_with("www."))
            })
            .collect::<Vec<_>>()
            .join(" ");
        // balisage restant : titres, emphase, citations, tirets de listes
        let l = l.trim_start_matches('#');
        let l: String = l
            .chars()
            .map(|c| match c {
                '*' | '_' | '`' | '~' | '>' | '|' => ' ',
                c => c,
            })
            .collect();
        let l = l.trim().to_string();
        if l.chars().any(|c| c.is_alphanumeric()) {
            out.push(l);
        }
    }
    out.join("\n")
}

/// Normalisation des termes techniques dans un texte MINUSCULE.
/// Appliquée avant le split : les remplacements sont bordés d'espaces pour ne
/// pas fusionner avec les mots adjacents. « .net » est traité à part avec des
/// bornes de mot : sans cela « exemple.net » deviendrait un faux « dotnet ».
fn normalize_tech(lower: &str) -> String {
    let mut s = lower.to_string();
    for (from, to) in NORMALIZE_TECH {
        s = s.replace(from, to);
    }
    // « .net » autonome (précédé d'un début/blank, suivi d'un blank/fin) :
    // « .NET » Microsoft, pas « monsite.net »
    let bytes_s = s.clone();
    let mut out = String::with_capacity(s.len());
    let bytes: Vec<char> = bytes_s.chars().collect();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == '.'
            && i + 3 <= bytes.len()
            && bytes[i + 1] == 'n'
            && bytes[i + 2] == 'e'
            && bytes[i + 3] == 't'
            && (i == 0 || !bytes[i - 1].is_alphanumeric())
            && (i + 4 >= bytes.len() || !bytes[i + 4].is_alphanumeric())
        {
            out.push_str(" dotnet ");
            i += 4;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    out
}

/// Tokenise un texte (minuscules, alphanum, filtre stop-words basique).
/// Les noms techniques à caractères spéciaux sont normalisés d'abord
/// (« C++ » → cpp), et les acronymes courts utiles (c, go, r, ai, ml, ci…)
/// sont préservés malgré la règle des 3 caractères.
pub fn tokenize(text: &str) -> Vec<String> {
    const STOP: &[&str] = &[
        "the", "a", "an", "and", "or", "of", "to", "in", "for", "on", "with", "is", "are", "be",
        "by", "at", "as", "it", "this", "that", "from", "your", "you", "we", "our", "not", "can",
        "using", "use", "used", "via", "based",
    ];
    let normalized = normalize_tech(&text.to_lowercase());
    let mut out = Vec::new();
    let mut cur = String::new();
    for ch in normalized.chars() {
        if ch.is_alphanumeric() {
            cur.push(ch.to_ascii_lowercase());
        } else if !cur.is_empty() {
            push_token(std::mem::take(&mut cur), &mut out, STOP);
        }
    }
    if !cur.is_empty() {
        push_token(cur, &mut out, STOP);
    }
    out
}

/// Applique les règles de conservation d'un mot : longueurs, stopwords
/// anglais, stopwords techniques GitHub, acronymes courts protégés.
fn push_token(tok: String, out: &mut Vec<String>, stop: &[&str]) {
    let kept = PROTECTED_SHORT.contains(&tok.as_str())
        || (tok.len() >= 3 && !stop.contains(&tok.as_str()) && !TECH_STOP.contains(&tok.as_str()));
    if kept {
        out.push(tok);
    }
}

/// Vecteur creux TF-IDF : (index vocabulaire, poids).
pub type SparseVec = HashMap<u32, f32>;

/// Construction pondérée des features textuelles d'un repository (audit §3.1) :
/// la description et les topics sont des signaux DÉLIBÉRÉS et nets, le README
/// un signal riche mais bruité — d'où des canaux séparés et pondérés
/// (description ×3, topics ×4, README nettoyé ×1). La pondération forte du
/// langage principal reste portée par les dimensions one-hot en aval.
pub fn compose_text(description: &str, readme: Option<&str>, topics: &[String]) -> String {
    let mut parts: Vec<String> = Vec::with_capacity(8);
    let d = description.trim();
    if !d.is_empty() {
        for _ in 0..3 {
            parts.push(d.to_string());
        }
    }
    let t = topics
        .iter()
        .map(|x| x.trim())
        .filter(|x| !x.is_empty())
        .map(|x| x.replace(['-', '_'], " "))
        .collect::<Vec<_>>()
        .join(" ");
    if !t.trim().is_empty() {
        for _ in 0..4 {
            parts.push(t.clone());
        }
    }
    if let Some(r) = readme {
        let c = clean_readme(r);
        if !c.trim().is_empty() {
            parts.push(c);
        }
    }
    parts.join(" ")
}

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
                .max_by(|a, b| {
                    a.1.partial_cmp(b.1)
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then(b.0.cmp(a.0))
                })
                .map(|(l, _)| *l);
            if let Some(b) = best
                && labels[i] != b {
                    labels[i] = b;
                    changed = true;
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
pub fn kmeans(
    vectors: &[&SparseVec],
    k: usize,
    iters: usize,
    seed: u64,
) -> (Vec<usize>, Vec<SparseVec>) {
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
    pub text: String, // description + readme + topics + langage
    pub language: Option<String>,
    pub stars: u64,
    pub forks: u32,
    pub open_issues: u32,
    pub activity: f32, // 0..1 (événements récents / fenêtre)
    pub growth: f32,   // croissance récente log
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
        return LayoutOutput {
            stars: vec![],
            galaxies: vec![],
            clusters: vec![],
        };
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
        return LayoutOutput {
            stars: vec![],
            galaxies: vec![],
            clusters: vec![],
        };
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

    // 2e passe (retour réel : 35 galaxies de 6-14 repos sur 66 = bouillie
    // visuelle) : une galaxie doit être un ÉCOSYSTÈME LISIBLE. Les fragments
    // sous le plancher sont fusionnés dans la communauté la plus SIMILAIRE —
    // cosinus du centroïde de features, pas simplement la plus grosse — pour
    // que leurs étoiles forment un amas sémantique au sein de la galaxie
    // hôte (hiérarchie domaines → sous-communautés, audit §3.2).
    let floor = ((n as f64) * 0.01).ceil().max(30.0) as usize;
    if merged.len() > 1 && merged.iter().filter(|(_, m)| m.len() >= floor).count() >= 1 {
        let mut stable: Vec<(u32, Vec<usize>)> = Vec::new(); // (label d'origine, membres)
        let mut fragments: Vec<(usize, u32, Vec<usize>)> = Vec::new(); // (docs min, label d'origine, membres)
        for (cid, members) in merged {
            if members.len() >= floor {
                stable.push((cid, members));
            } else {
                fragments.push((members[0], cid, members));
            }
        }
        // centroïdes des cibles stables, maintenus incrémentalement
        let mut cents: Vec<SparseVec> = stable
            .iter()
            .map(|(_, m)| community_centroid(vectors, m))
            .collect();
        fragments.sort_by(|a, b| b.2.len().cmp(&a.2.len()).then(a.0.cmp(&b.0)));
        for (_, _, members) in fragments {
            let fc = community_centroid(vectors, &members);
            let mut best = 0usize;
            let mut best_sim = f32::NEG_INFINITY;
            for (ti, c) in cents.iter().enumerate() {
                let s = cosine(&fc, c);
                if s > best_sim {
                    best_sim = s;
                    best = ti;
                }
            }
            stable[best].1.extend(members);
            cents[best] = community_centroid(vectors, &stable[best].1);
        }
        merged = stable
            .into_iter()
            .enumerate()
            .map(|(new_id, (_, members))| (new_id as CommunityId, members))
            .collect();
    }

    // 3. galaxies : sphère de Fibonacci + relaxation sémantique déterministe
    //    (les communautés similaires se rapprochent tout en gardant un espacement sain)
    let comm_cents: Vec<SparseVec> = merged
        .iter()
        .map(|(_, m)| community_centroid(vectors, m))
        .collect();
    // L'univers dispose d'une enveloppe plus vaste que les galaxies elles-mêmes :
    // leurs centres sont très éloignés sans étirer leurs disques ni les pousser
    // contre les limites spatiales.
    let galaxy_centers = semantic_galaxy_centers(&comm_cents, UNIVERSE_HALF_EXTENT * 0.80);

    // 4. par galaxie : k-means → amas, puis layout interne
    let mut stars_out: Vec<Star> = Vec::with_capacity(n);
    let mut galaxies_out = Vec::new();
    let mut clusters_out = Vec::new();
    let mut cluster_id = 0u32;

    for (gi, (cid, members)) in merged.iter().enumerate() {
        let count = members.len();
        let center = galaxy_centers[gi];
        // rayon de galaxie proportionnel à la racine cubique du nombre de repos
        // Taille absolue volontairement indépendante de l'enveloppe globale :
        // agrandir l'univers augmente l'espace négatif, pas la taille des galaxies.
        let galaxy_radius = 960_000.0 * ((count as f64) / (n as f64)).powf(1.0 / 3.0) + 24_000.0;
        let shape = pick_shape(*cid, count);
        let k = ((count as f64).sqrt() / 2.2).ceil().clamp(1.0, 48.0) as usize;
        let sub_vecs: Vec<&SparseVec> = members.iter().map(|&i| &vectors[i]).collect();
        let seed = hash64(repos[members[0]].id);
        let (assign, cl_centroids) = kmeans(&sub_vecs, k, 30, seed);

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
        // Ordonnancement glouton par similarité cosinus entre centroïdes d'amas
        // pour que les amas sémantiquement proches soient voisins sur les bras.
        if sorted_clusters.len() > 2 && !cl_centroids.is_empty() {
            let mut ordered = Vec::with_capacity(sorted_clusters.len());
            let mut used = vec![false; sorted_clusters.len()];
            ordered.push(sorted_clusters[0].clone());
            used[0] = true;
            for _ in 1..sorted_clusters.len() {
                let last_c = ordered.last().unwrap().0;
                let mut best_idx = None;
                let mut best_sim = f32::NEG_INFINITY;
                for (idx, (cid_k, _)) in sorted_clusters.iter().enumerate() {
                    if used[idx] {
                        continue;
                    }
                    let sim = if last_c < cl_centroids.len() && *cid_k < cl_centroids.len() {
                        cosine(&cl_centroids[last_c], &cl_centroids[*cid_k])
                    } else {
                        0.0
                    };
                    if sim > best_sim {
                        best_sim = sim;
                        best_idx = Some(idx);
                    }
                }
                if let Some(bi) = best_idx {
                    used[bi] = true;
                    ordered.push(sorted_clusters[bi].clone());
                }
            }
            sorted_clusters = ordered;
        }

        // couleur moyenne de la galaxie = couleur du langage dominant
        let lang_counts = dominant_language(repos, members);
        let color = lang_counts
            .first()
            .map(|(l, _)| gu_data_model::language_color(l))
            .unwrap_or([0x8a, 0x8f, 0x98]);
        // keywords = tokens les plus fréquents des membres (hors stop)
        let keywords = top_keywords(repos, members, 6);
        // étiquette : DOMAINE technologique (taxonomie) + SOUS-DOMAINE
        // sémantique quand il couvre assez de membres (« Intelligence
        // artificielle — LLM & grands modèles de langage »), sinon mot-clé
        // discriminant NON-langage, sinon domaine seul. Hors domaine : le
        // mot-clé découvert, en excluant les langages/plateformes (un langage
        // ne définit pas un écosystème).
        let toks: Vec<std::collections::HashSet<String>> = members
            .iter()
            .map(|&i| tokenize(&repos[i].text).into_iter().collect())
            .collect();
        let kw_label = capitalized(
            &keywords
                .iter()
                .find(|k| !LABEL_LANG_STOP.contains(&k.as_str()))
                .cloned()
                .unwrap_or_else(|| format!("communauté {cid}")),
        );
        let label = match domain_of_toks(&toks, members.len()) {
            Some((domain, _, _)) => {
                let sigs: &[&str] = DOMAINS
                    .iter()
                    .find(|(n, _)| *n == domain)
                    .map(|(_, s)| *s)
                    .unwrap_or(&[]);
                // 1) sous-domaine sémantique prioritaire
                // 2) sinon premier mot-clé non-signature, non-langage
                let sub = sub_domain_of(domain, &toks, members.len())
                    .map(|s| s.to_string())
                    .or_else(|| {
                        keywords
                            .iter()
                            .find(|k| {
                                !sigs.contains(&k.as_str())
                                    && !LABEL_LANG_STOP.contains(&k.as_str())
                            })
                            .cloned()
                    })
                    .unwrap_or_default();
                if sub.is_empty() {
                    domain.to_string()
                } else {
                    format!("{domain} — {sub}")
                }
            }
            None => kw_label,
        };

        let mut galaxy_activity = 0.0f32;
        // base inclinée du disque de la galaxie (attitude 3D déterministe)
        let (eu, ev, en) = galaxy_basis(seed);
        // rang de popularité réelle (stars desc, tie par id) : 0 = populaire
        let mut by_pop: Vec<usize> = members.clone();
        by_pop.sort_by(|&a, &b| {
            repos[b]
                .stars
                .cmp(&repos[a].stars)
                .then(repos[a].id.cmp(&repos[b].id))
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
            let mut cl_positions: Vec<DVec3> = Vec::with_capacity(m);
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
                        let wind = 2.6 * (r / (0.07 * galaxy_radius)).ln().max(0.0);
                        arm as f64 * (std::f64::consts::TAU / arms as f64) - wind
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
                let g = (h1 - 0.5) + (h2 - 0.5); // triangulaire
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
                cl_positions.push(pos_v);
                stars_out.push(make_star(&repos[ri], pos_arr, *cid, cluster_id));
            }
            let ccenter = acc / (m as f64).max(1.0);
            // Rayon de l'amas mesuré depuis SON PROPRE centroïde `ccenter`
            // (et non depuis le centre de la galaxie).
            let cmax = cl_positions
                .iter()
                .map(|p| (*p - ccenter).length())
                .fold(0.0f64, f64::max);
            let cluster_radius = (cmax * 0.90).max(galaxy_radius * 0.03);
            galaxy_activity += cl_members.iter().map(|&i| repos[i].activity).sum::<f32>();
            clusters_out.push(gu_data_model::ClusterInfo {
                id: cluster_id,
                galaxy: *cid,
                label: keywords
                    .get(ci.min(keywords.len().saturating_sub(1)))
                    .cloned()
                    .unwrap_or_else(|| format!("amas {cluster_id}")),
                centroid: [ccenter.x, ccenter.y, ccenter.z],
                radius: cluster_radius,
                count: m as u64,
            });
            cluster_id += 1;
        }
        galaxies_out.push(gu_data_model::GalaxyInfo {
            id: *cid,
            label,
            keywords: keywords.clone(),
            color,
            centroid: [center.x, center.y, center.z],
            radius: galaxy_radius,
            count: count as u64,
            shape,
            activity: (galaxy_activity / count.max(1) as f32).clamp(0.0, 1.0),
            // base réelle du disque où vivent les étoiles ci-dessus :
            // l'impostor lointain s'aligne dessus
            basis: [[eu.x, eu.y, eu.z], [ev.x, ev.y, ev.z], [en.x, en.y, en.z]],
        });
    }

    // dédoublonnage déterministe des étiquettes : deux communautés du même
    // domaine doivent rester distinguables — le suffixe parcourt les
    // mots-clés jusqu'à trouver une étiquette réellement libre
    let mut taken: HashSet<String> = HashSet::new();
    for g in &mut galaxies_out {
        if taken.insert(g.label.clone()) {
            continue;
        }
        let mut renamed = false;
        for kw in g.keywords.iter().skip(1) {
            let cand = format!("{} · {}", g.label, kw);
            if taken.insert(cand.clone()) {
                g.label = cand;
                renamed = true;
                break;
            }
        }
        if !renamed {
            let mut n = 2usize;
            loop {
                let cand = format!("{} · n°{n}", g.label);
                if taken.insert(cand.clone()) {
                    g.label = cand;
                    break;
                }
                n += 1;
            }
        }
    }
    LayoutOutput {
        stars: stars_out,
        galaxies: galaxies_out,
        clusters: clusters_out,
    }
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
    let a = if en.x.abs() > 0.8 {
        DVec3::new(0.0, 1.0, 0.0)
    } else {
        DVec3::new(1.0, 0.0, 0.0)
    };
    let eu = en.cross(a).normalize();
    let ev = en.cross(eu).normalize();
    (eu, ev, en)
}

/// Positionnement sémantique déterministe des centres de galaxies : part de
/// la sphère de Fibonacci puis rapproche les communautés similaires (cosinus)
/// tout en maintenant une répulsion minimale entre galaxies.
pub fn semantic_galaxy_centers(centroids: &[SparseVec], radius: f64) -> Vec<DVec3> {
    let g = centroids.len();
    let mut pos = fibonacci_sphere(g, radius);
    if g <= 2 {
        return pos;
    }
    let min_sep = (radius * 2.4 / (g as f64).sqrt()).max(radius * 0.22);
    for _ in 0..36 {
        let mut forces = vec![DVec3::ZERO; g];
        for i in 0..g {
            for j in (i + 1)..g {
                let d = pos[j] - pos[i];
                let dist = d.length().max(1.0);
                let dir = d / dist;
                let sim = cosine(&centroids[i], &centroids[j]) as f64;
                // attraction proportionnelle à la similarité sémantique
                let attract = sim * 0.04 * dist;
                // répulsion si trop proches
                let repel = if dist < min_sep {
                    (min_sep - dist) * 0.45
                } else {
                    0.0
                };
                let f = dir * (attract - repel);
                forces[i] += f;
                forces[j] -= f;
            }
        }
        for i in 0..g {
            let p = pos[i] + forces[i];
            let l = p.length().max(1.0);
            // projette sur la coquille sphérique (rayon ±12% selon l'équilibre)
            pos[i] = (p / l) * radius;
        }
    }
    pos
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
            DVec3::new(
                radius * r * theta.cos(),
                radius * y,
                radius * r * theta.sin(),
            )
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

/// Taxonomie des domaines technologiques : chaque domaine possède un jeu de
/// tokens signatures. Le NOM des communautés auto-détectées est choisi dans
/// cette taxonomie (base sémantique de l'audit, pas une liste figée : les
/// communautés restent DÉTECTÉES dans les données, seules leurs étiquettes
/// deviennent lisibles). Une communauté sans affiliation nette garde son
/// étiquette découverte (communautés émergentes).
const DOMAINS: &[(&str, &[&str])] = &[
    (
        "Intelligence artificielle",
        &[
            "ai",
            "ml",
            "llm",
            "gpt",
            "neural",
            "deep",
            "training",
            "inference",
            "model",
            "models",
            "transformers",
            "pytorch",
            "tensorflow",
            "onnx",
            "keras",
            "vision",
            "nlp",
            "embeddings",
            "agents",
            "agent",
            "rag",
            "diffusion",
            "datasets",
            "jupyter",
            "machine",
        ],
    ),
    (
        "Développement web",
        &[
            "web",
            "javascript",
            "typescript",
            "html",
            "css",
            "react",
            "reactjs",
            "vue",
            "vuejs",
            "angular",
            "svelte",
            "frontend",
            "nodejs",
            "nextjs",
            "nuxtjs",
            "vite",
            "webpack",
            "browser",
            "spa",
            "tailwind",
            "bootstrap",
            "wasm",
            "server-side",
            "webgl",
        ],
    ),
    (
        "Backend & API",
        &[
            "api",
            "rest",
            "graphql",
            "gql",
            "grpc",
            "backend",
            "microservices",
            "server",
            "http",
            "endpoint",
            "bff",
            "openapi",
            "swagger",
            "webhooks",
            "json",
            "ddd",
        ],
    ),
    (
        "Systèmes & langages",
        &[
            "rust",
            "cpp",
            "csharp",
            "compiler",
            "kernel",
            "linux",
            "memory",
            "allocator",
            "driver",
            "performance",
            "asm",
            "systems",
            "gc",
            "interpreter",
            "syntax",
            "runtime",
            "zig",
            "cpp",
        ],
    ),
    (
        "Cybersécurité",
        &[
            "security",
            "pentest",
            "cve",
            "exploit",
            "malware",
            "vulnerability",
            "vulnerabilities",
            "ctf",
            "hacking",
            "fuzzing",
            "firewall",
            "encryption",
            "tls",
            "osint",
            "phishing",
            "forensics",
            "reversing",
        ],
    ),
    (
        "DevOps & infrastructure",
        &[
            "docker",
            "kubernetes",
            "terraform",
            "ansible",
            "ci",
            "monitoring",
            "cloud",
            "aws",
            "azure",
            "gcp",
            "devops",
            "helm",
            "argocd",
            "prometheus",
            "grafana",
            "nginx",
            "proxy",
            "serverless",
            "sre",
            "automation",
            "deployment",
            "observability",
        ],
    ),
    (
        "Bases de données",
        &[
            "sql",
            "database",
            "postgres",
            "postgresql",
            "mysql",
            "redis",
            "sqlite",
            "mongodb",
            "analytics",
            "olap",
            "warehouse",
            "db",
            "query",
            "index",
            "migration",
            "postgres",
        ],
    ),
    (
        "Développement de jeux",
        &[
            "game", "gamedev", "unity", "unreal", "godot", "games", "sprite", "raylib", "bevy",
            "pygame", "opengl", "vulkan", "voxel", "shaders", "rpg", "gameplay",
        ],
    ),
    (
        "Mobile",
        &[
            "android",
            "swift",
            "kotlin",
            "react-native",
            "expo",
            "mobile",
            "apk",
            "xcode",
            "swiftui",
            "flutter",
            "ios",
            "storekit",
        ],
    ),
    (
        "Robotique & IoT",
        &[
            "iot",
            "robot",
            "robotics",
            "arduino",
            "raspberry",
            "sensor",
            "mqtt",
            "embedded",
            "firmware",
            "esp32",
            "raspberrypi",
            "ros",
            "actuator",
            "telemetry",
        ],
    ),
    (
        "Sciences & recherche",
        &[
            "science",
            "physics",
            "simulation",
            "research",
            "paper",
            "quantum",
            "math",
            "mathematics",
            "statistics",
            "notebook",
            "scientific",
            "bioinformatics",
            "astronomy",
            "climate",
            "genomics",
            "numerical",
            "computing",
        ],
    ),
    (
        "Outils de développement",
        &[
            "cli",
            "editor",
            "terminal",
            "shell",
            "vim",
            "git",
            "github",
            "lint",
            "linter",
            "devtools",
            "debugger",
            "productivity",
            "tooling",
            "snippets",
            "keyboard",
            "themes",
            "dotfiles",
            "automation",
            "scaffolding",
            "formatters",
        ],
    ),
    (
        "Design",
        &[
            "design",
            "ui",
            "ux",
            "figma",
            "font",
            "icons",
            "theme",
            "prototyping",
            "typography",
            "palette",
            "css",
            "animations",
            "illustration",
            "graphic",
            "wireframe",
            "halo",
        ],
    ),
];

/// Sous-domaines par domaine : (nom lisible, signatures). Le premier
/// sous-thème couvrant >= 25 % des membres d'une galaxie gagne
/// (départage : ratio de couverture, puis nombre de hits, puis ordre).
/// Base sémantique extensible — pas une liste figée.
const SUB_DOMAINS: &[(&str, &[(&str, &[&str])])] = &[
    (
        "Intelligence artificielle",
        &[
            (
                "LLM & grands modèles de langage",
                &[
                    "llm",
                    "gpt",
                    "llama",
                    "mistral",
                    "gemini",
                    "ollama",
                    "transformers",
                    "tokenizer",
                    "finetuning",
                    "prompt",
                    "prompts",
                    "chatbot",
                    "openai",
                    "anthropic",
                ],
            ),
            (
                "Agents IA autonomes",
                &[
                    "agent",
                    "agents",
                    "autonomous",
                    "autogpt",
                    "crewai",
                    "langchain",
                    "langgraph",
                    "tool",
                    "tools",
                    "function-calling",
                    "multi-agent",
                    "mcp",
                ],
            ),
            (
                "Vision par ordinateur",
                &[
                    "vision",
                    "yolo",
                    "detection",
                    "segmentation",
                    "ocr",
                    "opencv",
                    "image",
                    "images",
                    "pose",
                    "classification",
                    "resnet",
                    "detr",
                ],
            ),
            (
                "Génération d'images & vidéo",
                &[
                    "diffusion",
                    "stable-diffusion",
                    "sdxl",
                    "midjourney",
                    "dalle",
                    "img2img",
                    "text2img",
                    "gan",
                    "comfyui",
                    "aigc",
                    "video-generation",
                ],
            ),
            (
                "NLP & traitement du texte",
                &[
                    "nlp",
                    "sentiment",
                    "translation",
                    "summarization",
                    "ner",
                    "bert",
                    "text",
                    "language",
                    "spacy",
                    "tokenization",
                ],
            ),
            (
                "RAG & recherche sémantique",
                &[
                    "rag",
                    "retrieval",
                    "embedding",
                    "embeddings",
                    "vectordb",
                    "vector",
                    "semantic",
                    "rerank",
                    "pinecone",
                    "weaviate",
                    "qdrant",
                    "chroma",
                ],
            ),
            (
                "Speech & audio",
                &[
                    "speech",
                    "whisper",
                    "tts",
                    "stt",
                    "audio",
                    "voice",
                    "asr",
                    "transcription",
                    "speaker",
                    "vad",
                ],
            ),
            (
                "Frameworks ML & entraînement",
                &[
                    "pytorch",
                    "tensorflow",
                    "keras",
                    "jax",
                    "sklearn",
                    "scikit",
                    "xgboost",
                    "lightgbm",
                    "huggingface",
                    "training",
                    "train",
                    "finetune",
                ],
            ),
            (
                "Inférence & déploiement de modèles",
                &[
                    "onnx",
                    "tensorrt",
                    "inference",
                    "serving",
                    "triton",
                    "vllm",
                    "llamacpp",
                    "quantization",
                    "gguf",
                    "deployment",
                    "fastapi",
                ],
            ),
            (
                "Datasets & évaluation",
                &[
                    "dataset",
                    "datasets",
                    "benchmark",
                    "evaluation",
                    "evals",
                    "leaderboard",
                    "huggingface",
                ],
            ),
        ],
    ),
    (
        "Développement web",
        &[
            (
                "React & Next.js",
                &[
                    "react",
                    "reactjs",
                    "react-native",
                    "hooks",
                    "jsx",
                    "nextjs",
                    "remix",
                    "redux",
                    "zustand",
                ],
            ),
            (
                "Vue & Nuxt",
                &["vue", "vuejs", "nuxt", "nuxtjs", "pinia", "vuetify"],
            ),
            (
                "Angular & Svelte",
                &["angular", "svelte", "sveltekit", "rxjs"],
            ),
            (
                "CSS, Tailwind & design systems",
                &[
                    "tailwind",
                    "css",
                    "bootstrap",
                    "sass",
                    "scss",
                    "postcss",
                    "design-system",
                    "storybook",
                    "ui",
                    "components",
                ],
            ),
            (
                "Build, bundlers & tooling",
                &[
                    "vite",
                    "webpack",
                    "rollup",
                    "esbuild",
                    "swc",
                    "babel",
                    "turbopack",
                    "parcel",
                    "npm",
                    "yarn",
                    "pnpm",
                ],
            ),
            (
                "WebGL, 3D & shaders",
                &[
                    "webgl",
                    "threejs",
                    "babylonjs",
                    "shader",
                    "shaders",
                    "canvas",
                    "3d",
                    "glsl",
                    "dx11",
                    "vulkan",
                ],
            ),
            (
                "WebAssembly",
                &["wasm", "webassembly", "wasi", "emscripten"],
            ),
            (
                "PWA & APIs web",
                &[
                    "pwa",
                    "service-worker",
                    "serviceworker",
                    "offline",
                    "manifest",
                    "web-api",
                    "webapi",
                    "fetch",
                    "websocket",
                    "websockets",
                ],
            ),
        ],
    ),
    (
        "Backend & API",
        &[
            (
                "REST & HTTP",
                &[
                    "rest",
                    "restful",
                    "http",
                    "endpoint",
                    "endpoints",
                    "openapi",
                    "swagger",
                    "fastapi",
                    "flask",
                    "expressjs",
                    "django",
                ],
            ),
            (
                "GraphQL",
                &["graphql", "gql", "apollo", "relay", "resolvers", "schema"],
            ),
            ("gRPC & protobuf", &["grpc", "protobuf", "proto", "rpc"]),
            (
                "Microservices & messaging",
                &[
                    "microservices",
                    "message",
                    "messages",
                    "queue",
                    "queues",
                    "kafka",
                    "rabbitmq",
                    "redis",
                    "event-driven",
                    "eventbus",
                    "webhooks",
                ],
            ),
            (
                "Auth & identité",
                &[
                    "auth",
                    "authentication",
                    "oauth",
                    "jwt",
                    "oidc",
                    "saml",
                    "sso",
                    "identity",
                    "login",
                    "password",
                ],
            ),
            (
                "Bases de données & ORM",
                &[
                    "orm",
                    "prisma",
                    "typeorm",
                    "sequelize",
                    "sqlalchemy",
                    "migration",
                    "migrations",
                    "sql",
                    "query",
                    "schema",
                ],
            ),
        ],
    ),
    (
        "Systèmes & langages",
        &[
            (
                "Compilateurs & langages",
                &[
                    "compiler",
                    "compilers",
                    "lexer",
                    "parser",
                    "ast",
                    "llvm",
                    "interpreter",
                    "vm",
                    "bytecode",
                    "jit",
                    "wasm",
                ],
            ),
            (
                "Rust & performance système",
                &[
                    "rust",
                    "cargo",
                    "async",
                    "tokio",
                    "memory",
                    "unsafe",
                    "allocator",
                    "performance",
                    "benchmark",
                    "profiling",
                ],
            ),
            (
                "C, C++ & embarqué bas niveau",
                &[
                    "cpp",
                    "c",
                    "kernel",
                    "driver",
                    "drivers",
                    "embedded",
                    "firmware",
                    "asm",
                    "assembly",
                    "baremetal",
                    "syscall",
                ],
            ),
            (
                ".NET & C#",
                &[
                    "csharp", "dotnet", "aspnet", "blazor", "wpf", "winforms", "nuget",
                ],
            ),
            (
                "Systèmes d'exploitation",
                &[
                    "kernel",
                    "linux",
                    "os",
                    "scheduler",
                    "syscall",
                    "filesystem",
                    "bootloader",
                    "driver",
                ],
            ),
            (
                "Runtime & garbage collection",
                &[
                    "runtime",
                    "gc",
                    "garbage",
                    "allocator",
                    "memory",
                    "profiler",
                    "jvm",
                    "vm",
                ],
            ),
            (
                "Réseau système & protocoles",
                &[
                    "tcp",
                    "udp",
                    "socket",
                    "sockets",
                    "protocol",
                    "protocols",
                    "packet",
                    "pcap",
                    "networking",
                ],
            ),
        ],
    ),
    (
        "Cybersécurité",
        &[
            (
                "Pentest & CTF",
                &[
                    "pentest",
                    "ctf",
                    "hacking",
                    "hacker",
                    "exploit",
                    "exploits",
                    "payload",
                    "shellcode",
                    "redteam",
                    "red-team",
                    "writeup",
                ],
            ),
            (
                "Malware & analyse",
                &[
                    "malware",
                    "ransomware",
                    "trojan",
                    "keylogger",
                    "botnet",
                    "reverse",
                    "reversing",
                    "ida",
                    "ghidra",
                    "disassembler",
                    "forensics",
                ],
            ),
            (
                "Vulnérabilités & CVE",
                &[
                    "cve",
                    "vulnerability",
                    "vulnerabilities",
                    "cwe",
                    "patch",
                    "0day",
                    "zero-day",
                    "advisory",
                ],
            ),
            (
                "Cryptographie & identité",
                &[
                    "crypto",
                    "cryptography",
                    "encryption",
                    "decryption",
                    "aes",
                    "rsa",
                    "tls",
                    "ssl",
                    "certificate",
                    "hash",
                    "hashing",
                    "blockchain",
                ],
            ),
            (
                "Sécurité réseau & web",
                &[
                    "firewall", "ids", "ips", "waf", "proxy", "vpn", "siem", "soc", "phishing",
                    "osint", "owasp", "xss", "csrf", "sqli",
                ],
            ),
            (
                "Bug bounty & défense",
                &[
                    "bounty",
                    "hardening",
                    "sandbox",
                    "honeypot",
                    "audit",
                    "scanning",
                    "nmap",
                    "metasploit",
                    "burpsuite",
                ],
            ),
        ],
    ),
    (
        "DevOps & infrastructure",
        &[
            (
                "Conteneurs & orchestration",
                &[
                    "docker",
                    "dockerfile",
                    "container",
                    "containers",
                    "kubernetes",
                    "k8s",
                    "helm",
                    "compose",
                    "podman",
                    "containerd",
                ],
            ),
            (
                "Infrastructure as code",
                &[
                    "terraform",
                    "ansible",
                    "puppet",
                    "chef",
                    "iac",
                    "cloudformation",
                    "pulumi",
                    "vagrant",
                ],
            ),
            (
                "CI/CD & déploiement",
                &[
                    "ci",
                    "cd",
                    "cicd",
                    "pipeline",
                    "pipelines",
                    "github-actions",
                    "gitlab-ci",
                    "jenkins",
                    "argocd",
                    "argo",
                    "flux",
                    "deployment",
                    "deploy",
                    "rollout",
                    "canary",
                ],
            ),
            (
                "Cloud & hébergement",
                &[
                    "aws",
                    "azure",
                    "gcp",
                    "cloud",
                    "serverless",
                    "lambda",
                    "ec2",
                    "s3",
                    "heroku",
                    "vercel",
                    "netlify",
                    "nginx",
                    "apache",
                    "caddy",
                    "traefik",
                ],
            ),
            (
                "Observabilité & monitoring",
                &[
                    "monitoring",
                    "observability",
                    "prometheus",
                    "grafana",
                    "metrics",
                    "logging",
                    "logs",
                    "tracing",
                    "jaeger",
                    "datadog",
                    "splunk",
                    "elk",
                    "alerting",
                    "slo",
                    "sla",
                ],
            ),
            (
                "GitOps & plateformes",
                &[
                    "gitops",
                    "argocd",
                    "flux",
                    "internal-developer-platform",
                    "backstage",
                    "platform-engineering",
                ],
            ),
        ],
    ),
    (
        "Bases de données",
        &[
            (
                "SQL relationnel",
                &[
                    "sql",
                    "postgres",
                    "postgresql",
                    "mysql",
                    "mariadb",
                    "sqlite",
                    "cockroachdb",
                    "mssql",
                    "oracle",
                    "plsql",
                ],
            ),
            (
                "NoSQL & documents",
                &[
                    "nosql",
                    "mongodb",
                    "mongo",
                    "couchdb",
                    "dynamodb",
                    "document",
                    "documents",
                    "firestore",
                ],
            ),
            (
                "Clé-valeur & cache",
                &[
                    "redis",
                    "memcached",
                    "valkey",
                    "cache",
                    "caching",
                    "kv",
                    "key-value",
                ],
            ),
            (
                "Recherche & vectoriel",
                &[
                    "elasticsearch",
                    "opensearch",
                    "solr",
                    "lucene",
                    "meilisearch",
                    "typesense",
                    "algolia",
                    "vector",
                    "vectordb",
                    "pgvector",
                    "milvus",
                    "weaviate",
                    "qdrant",
                ],
            ),
            (
                "OLAP & data warehouse",
                &[
                    "olap",
                    "clickhouse",
                    "duckdb",
                    "snowflake",
                    "bigquery",
                    "redshift",
                    "databricks",
                    "spark",
                    "hadoop",
                    "warehouse",
                    "analytics",
                    "etl",
                    "dbt",
                ],
            ),
            (
                "Streaming & séries temporelles",
                &[
                    "timeseries",
                    "timeseries",
                    "influxdb",
                    "kafka",
                    "pulsar",
                    "streaming",
                    "prometheus",
                    "tsdb",
                ],
            ),
            (
                "Graphe & ORM",
                &[
                    "graph",
                    "neo4j",
                    "arangodb",
                    "janusgraph",
                    "dgraph",
                    "orm",
                    "prisma",
                    "sqlalchemy",
                    "typeorm",
                    "sequelize",
                    "mongoose",
                ],
            ),
        ],
    ),
    (
        "Développement de jeux",
        &[
            (
                "Moteurs de jeu",
                &[
                    "unity",
                    "unreal",
                    "godot",
                    "bevy",
                    "raylib",
                    "love2d",
                    "phaser",
                    "cocos2d",
                    "cryengine",
                    "defold",
                ],
            ),
            (
                "Gameplay & mécaniques",
                &[
                    "gameplay",
                    "rpg",
                    "roguelike",
                    "metroidvania",
                    "platformer",
                    "shooter",
                    "fighting",
                    "puzzle",
                    "ai",
                    "npc",
                    "quests",
                    "inventory",
                    "crafting",
                ],
            ),
            (
                "Graphismes & shaders",
                &[
                    "shaders",
                    "shader",
                    "glsl",
                    "hlsl",
                    "sprite",
                    "sprites",
                    "voxel",
                    "voxels",
                    "opengl",
                    "vulkan",
                    "directx",
                    "rendering",
                    "renderer",
                    "lighting",
                    "post-processing",
                ],
            ),
            (
                "Physique & animation",
                &[
                    "physics",
                    "box2d",
                    "bullet",
                    "rapier",
                    "animation",
                    "animations",
                    "skeletal",
                    "rigging",
                    "ik",
                ],
            ),
            (
                "Audio & musique",
                &["audio", "music", "sound", "sfx", "fmod", "wwise", "midi"],
            ),
            (
                "Multijoueur & réseau",
                &[
                    "multiplayer",
                    "netcode",
                    "networking",
                    "sockets",
                    "lan",
                    "dedicated-server",
                    "p2p",
                    "matchmaking",
                ],
            ),
            (
                "Outils & level design",
                &[
                    "level",
                    "editor",
                    "tilemap",
                    "tileset",
                    "map-editor",
                    "modding",
                    "mods",
                    "assets",
                    "sprites",
                ],
            ),
        ],
    ),
    (
        "Mobile",
        &[
            (
                "Android & Kotlin",
                &[
                    "android",
                    "kotlin",
                    "jetpack",
                    "compose",
                    "gradle",
                    "apk",
                    "aab",
                    "room",
                    "coroutines",
                ],
            ),
            (
                "iOS & Swift",
                &[
                    "ios",
                    "swift",
                    "swiftui",
                    "uikit",
                    "xcode",
                    "appstore",
                    "storekit",
                    "combine",
                    "core-data",
                    "widgetkit",
                ],
            ),
            (
                "Cross-platform",
                &[
                    "flutter",
                    "dart",
                    "react-native",
                    "expo",
                    "ionic",
                    "capacitor",
                    "cordova",
                    "xamarin",
                    "qt",
                ],
            ),
            (
                "UI mobile & composants",
                &[
                    "material",
                    "material-design",
                    "cupertino",
                    "widgets",
                    "components",
                    "navigation",
                    "animations",
                ],
            ),
        ],
    ),
    (
        "Robotique & IoT",
        &[
            (
                "Cartes & microcontrôleurs",
                &[
                    "arduino",
                    "esp32",
                    "esp8266",
                    "raspberrypi",
                    "raspberry",
                    "stm32",
                    "pico",
                    "fpga",
                    "verilog",
                    "vhdl",
                ],
            ),
            (
                "ROS & robotique",
                &[
                    "ros",
                    "ros2",
                    "gazebo",
                    "moveit",
                    "slam",
                    "navigation",
                    "lidar",
                    "robot",
                    "robotics",
                    "arm",
                    "manipulator",
                    "drone",
                    "drones",
                    "uav",
                    "px4",
                ],
            ),
            (
                "Capteurs & actionneurs",
                &[
                    "sensor",
                    "sensors",
                    "actuator",
                    "imu",
                    "gps",
                    "telemetry",
                    "mqtt",
                    "modbus",
                    "can-bus",
                    "i2c",
                    "spi",
                ],
            ),
            (
                "IoT & domotique",
                &[
                    "iot",
                    "homeassistant",
                    "homekit",
                    "mqtt",
                    "zigbee",
                    "z-wave",
                    "matter",
                    "smart-home",
                    "embedded",
                ],
            ),
        ],
    ),
    (
        "Sciences & recherche",
        &[
            (
                "Physique & simulation",
                &[
                    "physics",
                    "simulation",
                    "simulator",
                    "quantum",
                    "molecular",
                    "dynamics",
                    "fem",
                    "monte-carlo",
                    "cuda",
                    "gpu",
                ],
            ),
            (
                "Mathématiques & algo",
                &[
                    "math",
                    "mathematics",
                    "algorithm",
                    "algorithms",
                    "numerical",
                    "optimization",
                    "graph",
                    "graphs",
                    "combinatorics",
                    "cryptography",
                ],
            ),
            (
                "Data science & stats",
                &[
                    "statistics",
                    "statistical",
                    "pandas",
                    "numpy",
                    "scipy",
                    "matplotlib",
                    "data-analysis",
                    "visualization",
                    "data-visualization",
                    "jupyter",
                    "notebook",
                ],
            ),
            (
                "Bio-informatique & santé",
                &[
                    "bioinformatics",
                    "genomics",
                    "dna",
                    "protein",
                    "biopython",
                    "health",
                    "medical",
                    "imaging",
                    "radiology",
                    "dicom",
                ],
            ),
            (
                "Climat & environnement",
                &[
                    "climate",
                    "weather",
                    "environment",
                    "carbon",
                    "sustainability",
                    "remote-sensing",
                    "satellite",
                    "gis",
                ],
            ),
            (
                "Astronomie",
                &[
                    "astronomy",
                    "astrophysics",
                    "telescope",
                    "nasa",
                    "space",
                    "orbital",
                    "satellite",
                    "fits",
                ],
            ),
            (
                "Recherche reproductible",
                &[
                    "paper",
                    "papers",
                    "latex",
                    "citation",
                    "reproducible",
                    "experiment",
                    "experiments",
                    "benchmark",
                ],
            ),
        ],
    ),
    (
        "Outils de développement",
        &[
            (
                "Éditeurs & IDE",
                &[
                    "vim",
                    "neovim",
                    "vscode",
                    "idea",
                    "jetbrains",
                    "editor",
                    "ide",
                    "lsp",
                    "language-server",
                    "extension",
                    "extensions",
                    "plugin",
                    "plugins",
                ],
            ),
            (
                "Terminal & shell",
                &[
                    "terminal",
                    "shell",
                    "zsh",
                    "bash",
                    "fish",
                    "tmux",
                    "alacritty",
                    "iterm",
                    "warp",
                    "wezterm",
                    "cli",
                    "tui",
                ],
            ),
            (
                "Git & GitHub",
                &[
                    "git",
                    "github",
                    "gitlab",
                    "bitbucket",
                    "commit",
                    "hooks",
                    "actions",
                    "workflows",
                    "pr",
                    "pull-request",
                    "branch",
                ],
            ),
            (
                "Qualité & tests",
                &[
                    "linter",
                    "lint",
                    "linting",
                    "formatter",
                    "formatters",
                    "prettier",
                    "eslint",
                    "debugger",
                    "testing",
                    "tests",
                    "unit-test",
                    "e2e",
                    "coverage",
                    "static-analysis",
                ],
            ),
            (
                "Productivité & dotfiles",
                &[
                    "dotfiles",
                    "productivity",
                    "snippets",
                    "keyboard",
                    "shortcuts",
                    "automation",
                    "themes",
                    "wallpapers",
                    "macos",
                    "alfred",
                    "raycast",
                ],
            ),
        ],
    ),
    (
        "Design",
        &[
            (
                "UI/UX & prototypage",
                &[
                    "ui",
                    "ux",
                    "figma",
                    "prototype",
                    "prototyping",
                    "wireframe",
                    "wireframes",
                    "user-research",
                    "design-system",
                    "usability",
                ],
            ),
            (
                "Typographie & fontes",
                &[
                    "font",
                    "fonts",
                    "typography",
                    "typeface",
                    "glyphs",
                    "variable-fonts",
                ],
            ),
            (
                "Icônes & illustrations",
                &[
                    "icons",
                    "icon",
                    "illustration",
                    "illustrations",
                    "svg",
                    "vector",
                    "graphic",
                    "graphics",
                    "logo",
                    "logos",
                ],
            ),
            (
                "Thèmes & palettes",
                &[
                    "theme",
                    "themes",
                    "palette",
                    "palettes",
                    "color",
                    "colors",
                    "dark-mode",
                    "css",
                    "tailwind",
                ],
            ),
            (
                "Motion & animation",
                &[
                    "animations",
                    "animation",
                    "motion",
                    "lottie",
                    "gsap",
                    "framer-motion",
                    "css-animations",
                    "transitions",
                ],
            ),
        ],
    ),
];

/// Affiliation d'une communauté à un domaine : compte les membres dont les
/// tokens de texte/one-hot rencontrent la liste de signatures. Renvoie le
/// domaine majoritaire si au moins `min_ratio` des membres y touchent.
#[cfg(test)]
fn domain_of(repos: &[RepoFeatures], members: &[usize]) -> Option<(&'static str, f32, usize)> {
    if members.is_empty() {
        return None;
    }
    // tokens par membre, mis en cache pour le passage domaine-par-domaine
    let toks: Vec<std::collections::HashSet<String>> = members
        .iter()
        .map(|&i| tokenize(&repos[i].text).into_iter().collect())
        .collect();
    domain_of_toks(&toks, members.len())
}

/// Même scoring de domaine, sur des tokens déjà calculés (partagé avec
/// la recherche de sous-domaine pour ne pas re-tokeniser les membres).
fn domain_of_toks(
    toks: &[std::collections::HashSet<String>],
    n: usize,
) -> Option<(&'static str, f32, usize)> {
    let mut best: Option<(&'static str, f32, usize)> = None;
    for (name, signatures) in DOMAINS {
        let sigs: std::collections::HashSet<&str> = signatures.iter().copied().collect();
        let hits = toks
            .iter()
            .filter(|t| t.iter().any(|k| sigs.contains(k.as_str())))
            .count();
        if hits == 0 {
            continue;
        }
        let ratio = hits as f32 / n as f32;
        // départage : ratio, puis nombre de hits, puis ordre du domaine
        let take = match best {
            Some((_, br, bh)) => ratio > br || (ratio == br && hits > bh),
            None => true,
        };
        if take && ratio >= 0.30 {
            best = Some((name, ratio, hits));
        }
    }
    best
}

/// Sous-thème d'un domaine : premier sous-domaine de `SUB_DOMAINS` couvrant
/// au moins 25 % des membres (départage ratio > hits > ordre).
fn sub_domain_of(
    domain: &str,
    toks: &[std::collections::HashSet<String>],
    n: usize,
) -> Option<&'static str> {
    let subs: &[(&str, &[&str])] = SUB_DOMAINS
        .iter()
        .find(|(d, _)| *d == domain)
        .map(|(_, s)| *s)
        .unwrap_or(&[]);
    let mut best: Option<(&'static str, f32, usize)> = None;
    for (name, sigs) in subs {
        let set: std::collections::HashSet<&str> = sigs.iter().copied().collect();
        let hits = toks
            .iter()
            .filter(|t| t.iter().any(|k| set.contains(k.as_str())))
            .count();
        if hits == 0 {
            continue;
        }
        let ratio = hits as f32 / n.max(1) as f32;
        let take = match best {
            Some((_, br, bh)) => ratio > br || (ratio == br && hits > bh),
            None => true,
        };
        if take && ratio >= 0.25 {
            best = Some((name, ratio, hits));
        }
    }
    best.map(|(n, _, _)| n)
}

/// Centroïde de features d'une communauté (moyenne des vecteurs membres).
fn community_centroid(vectors: &[SparseVec], members: &[usize]) -> SparseVec {
    let mut c: SparseVec = HashMap::new();
    for &i in members {
        for (k, v) in vectors[i].iter() {
            *c.entry(*k).or_insert(0.0) += v;
        }
    }
    let m = members.len().max(1) as f32;
    for v in c.values_mut() {
        *v /= m;
    }
    c
}

/// Met en majusculeinitiale un label (labelisation lisible même sans domaine).
fn capitalized(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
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
    v.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.0.cmp(&b.0))
    });
    v.truncate(k);
    v.into_iter().map(|(t, _)| t).collect()
}

/// Construit l'étoile (propriétés visuelles dérivées des métriques réelles).
pub fn make_star(
    r: &RepoFeatures,
    pos: [f64; 3],
    community: CommunityId,
    cluster: ClusterId,
) -> Star {
    // taille : échelle logarithmique de la popularité historique
    let size = (1.0 + (r.stars as f64 + 1.0).log10() * 2.2).min(14.0) as f32;
    let color_rgb = r
        .language
        .as_deref()
        .map(gu_data_model::language_color)
        .unwrap_or([0x8a, 0x8f, 0x98]);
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
                    language: Some(
                        match ti {
                            0 => "Python",
                            1 => "TypeScript",
                            _ => "Rust",
                        }
                        .into(),
                    ),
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
    fn sous_domaines_et_labels_sans_langage() {
        // blob IA avec forte dominante LLM
        let mut repos = synth_repos();
        for r in repos.iter_mut().take(40) {
            r.text =
                "llm gpt llama transformers prompt chatbot inference vllm ollama tokenizer".into();
        }
        let toks: Vec<std::collections::HashSet<String>> = (0..40)
            .map(|i| tokenize(&repos[i].text).into_iter().collect())
            .collect();
        // sous-domaine LLM détecté sur le blob IA
        let sub = sub_domain_of("Intelligence artificielle", &toks, 40);
        assert_eq!(sub, Some("LLM & grands modèles de langage"));
        // un blob dominé par un langage seul ne produit PAS un label « Python »
        let mut lang_only = synth_repos();
        for r in lang_only.iter_mut() {
            r.text = "python python python code".into();
        }
        let kws = top_keywords(&lang_only, &(0..40).collect::<Vec<_>>(), 6);
        let kw_label = kws
            .iter()
            .find(|k| !LABEL_LANG_STOP.contains(&k.as_str()))
            .cloned()
            .unwrap_or_else(|| "communauté".to_string());
        assert_ne!(kw_label.to_lowercase(), "python");
    }

    #[test]
    fn tokenize_filtre_stopwords() {
        let t = tokenize("The quick brown fox and the lazy dog");
        assert!(t.contains(&"quick".to_string()));
        assert!(!t.contains(&"the".to_string()));
        assert!(!t.contains(&"and".to_string()));
    }

    #[test]
    fn tokenize_preserve_acronymes_et_langages() {
        let t = tokenize("A C++ library for C# with node.js and .NET, for AI/ML in Go and R");
        assert!(t.contains(&"cpp".to_string()), "C++ normalisé : {t:?}");
        assert!(t.contains(&"csharp".to_string()));
        assert!(t.contains(&"nodejs".to_string()));
        assert!(t.contains(&"dotnet".to_string()));
        assert!(t.contains(&"ai".to_string()), "AI court préservé : {t:?}");
        assert!(t.contains(&"ml".to_string()));
        assert!(t.contains(&"go".to_string()), "Go court préservé : {t:?}");
        assert!(t.contains(&"r".to_string()), "R court préservé : {t:?}");
        // « library »/« for » : stopwords techniques et anglais → absents
        assert!(!t.contains(&"library".to_string()));
        assert!(!t.contains(&"for".to_string()));
    }

    #[test]
    fn tokenize_tue_le_bruit_github() {
        let t = tokenize("https code plus awesome learning skills repository");
        for w in [
            "https",
            "code",
            "plus",
            "awesome",
            "learning",
            "skills",
            "repository",
        ] {
            assert!(
                !t.contains(&w.to_string()),
                "« {w} » doit être filtré : {t:?}"
            );
        }
    }

    #[test]
    fn dotnet_bornes_ne_vire_pas_les_domaines() {
        let t = tokenize("Built with .NET core, hosted at monsite.net and ASP.NET");
        assert!(t.contains(&"dotnet".to_string()), "{t:?}");
        assert!(t.contains(&"aspnet".to_string()));
        // « monsite.net » ne doit PAS produire un dotnet parasite
        assert_eq!(
            t.iter().filter(|x| x.as_str() == "dotnet").count(),
            1,
            "{t:?}"
        );
    }

    #[test]
    fn clean_readme_déshabille_sans_tronquer() {
        let md = r#"# Awesome Project
[![Build Status](https://img.shields.io/badge/build-passing)](https://example.com)
A tool to [parse data](https://github.com/x/y) quickly.
```rust
let code_sample = "ignored";
```
See docs at https://example.com/docs and www.other.org.
## License
MIT License - see LICENSE file.
Copyright 2026 Someone
"#;
        let c = clean_readme(md);
        assert!(c.contains("parse data"), "texte du lien conservé : {c:?}");
        assert!(c.contains("quickly"), "{c:?}");
        assert!(!c.contains("shields.io"), "{c:?}");
        assert!(!c.contains("code_sample"), "fence ignoré : {c:?}");
        assert!(!c.contains("http"), "{c:?}");
        assert!(!c.contains("License"), "bloc licence ignoré : {c:?}");
        assert!(!c.contains("Copyright"), "{c:?}");
        // le TITRE du projet est du texte légitime, il doit être conservé
        assert!(c.contains("Project"), "titre conservé : {c:?}");
        assert!(
            c.contains("parse data quickly") || c.contains("parse data quickly."),
            "soudure du lien corrigée : {c:?}"
        );
    }

    #[test]
    fn compose_text_ponderee_par_canaux() {
        let topics = vec!["machine-learning".to_string(), "llm".to_string()];
        let t = compose_text("réel", None, &topics);
        let count = |needle: &str| t.split_whitespace().filter(|w| *w == needle).count();
        // description ×3
        assert_eq!(count("réel"), 3);
        // topics ×4, séparateurs normalisés en espaces
        assert_eq!(count("machine"), 4);
        assert_eq!(count("learning"), 4);
        assert!(count("llm") >= 4);
        // readme nettoyé ×1
        let readme = "*Stars: 1k*\n\n```js\nbad()\n```\nReal prose about tensors.\n";
        let t2 = compose_text("réel", Some(readme), &topics);
        assert!(t2.contains("prose"));
        assert!(t2.contains("tensors"));
        assert!(!t2.contains("bad()"), "{t2:?}");
        assert!(
            !t2.contains("*"),
            "les marqueurs d'emphase disparaissent : {t2:?}"
        );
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
    fn galaxies_nommees_par_domaine() {
        let repos = synth_repos();
        let out = layout_universe(&repos);
        assert!(!out.galaxies.is_empty());
        // aucun garbage-token de l'audit comme étiquette
        for g in &out.galaxies {
            for w in ["code", "plus", "https", "awesome", "learning", "skills"] {
                assert_ne!(g.label, w, "étiquette inacceptable : {w}");
            }
        }
        // les trois blobs synthétiques doivent porter leur DOMAINE
        let labels = out
            .galaxies
            .iter()
            .map(|g| g.label.as_str())
            .collect::<Vec<_>>();
        let has = |frag: &str| labels.iter().any(|l| l.starts_with(frag));
        assert!(has("Intelligence artificielle"), "domains: {labels:?}");
        assert!(has("Développement web"), "domains: {labels:?}");
        assert!(has("Bases de données"), "domains: {labels:?}");
        // dédoublonnage : étiquettes toutes distinctes
        let mut uniq = labels.clone();
        uniq.sort();
        uniq.dedup();
        assert_eq!(
            uniq.len(),
            labels.len(),
            "doublons d'étiquettes : {labels:?}"
        );
        // les mots-clés sont exposés pour l'affichage
        for g in &out.galaxies {
            assert!(!g.keywords.is_empty(), "keywords vides pour {g:?}");
        }
    }

    #[test]
    fn domain_of_affilie_correctement() {
        let repos = synth_repos();
        // blob 0 = IA (0..40), blob 2 = bases de données (80..120)
        let ai = domain_of(&repos, &(0..40).collect::<Vec<_>>());
        assert_eq!(ai.map(|(d, _, _)| d), Some("Intelligence artificielle"));
        let db = domain_of(&repos, &(80..120).collect::<Vec<_>>());
        assert_eq!(db.map(|(d, _, _)| d), Some("Bases de données"));
        // membres vides : aucune affiliation
        assert!(domain_of(&repos, &[]).is_none());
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
