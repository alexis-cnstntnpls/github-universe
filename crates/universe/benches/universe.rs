//! Benches du pipeline univers : TF-IDF, cosinus, index inversé, graphe kNN,
//! layout complet. Données synthétiques clairement identifiées (bench moteur
//! uniquement) avec un vocabulaire RÉALISTE : l'ancien générateur (12 mots
//! partagés par tous les docs) donnait des vecteurs quasi vides après le
//! filtre idf (df < 60 %) et mesurait des fast-paths, pas la similarité.
//!
//! Lancer : cargo bench -p gu-universe

use criterion::{Criterion, criterion_group, criterion_main};
use gu_universe::{
    RepoFeatures, SparseIndex, SparseVec, Tfidf, build_feature_space, cosine, knn_graph,
    layout_universe,
};

/// Corpus synthétique : 2 000 mots, 40 tirés uniformément par document —
/// après le filtre idf les vecteurs gardent ~40 termes non nuls et les
/// posting lists mesurent n/50, comme sur les données réelles.
fn synth_repos(n: usize) -> Vec<RepoFeatures> {
    use rand::rngs::StdRng;
    use rand::{RngExt, SeedableRng};
    let mut r = StdRng::seed_from_u64(7);
    (0..n)
        .map(|i| {
            let mut text = String::new();
            for _ in 0..40 {
                text.push_str(&format!("w{} ", r.random_range(0..2000)));
            }
            RepoFeatures {
                id: i as u64 + 1,
                name: format!("synth/repo-{i}"),
                text,
                language: Some(if i % 2 == 0 { "Rust" } else { "Python" }.into()),
                stars: r.random_range(0..100_000u64),
                forks: r.random_range(0..5_000u32),
                open_issues: r.random_range(0..500u32),
                activity: r.random::<f32>(),
                growth: r.random::<f32>() * 6.0,
                events_24h: r.random_range(0..200u64),
                stars_gained_24h: r.random_range(0..100i64),
                stars_gained_7d: r.random_range(0..500i64),
            }
        })
        .collect()
}

fn vecs_for(n: usize) -> Vec<SparseVec> {
    let repos = synth_repos(n);
    let texts: Vec<String> = repos
        .iter()
        .map(|r| {
            let lang = r.language.clone().unwrap_or_default().replace(' ', "_");
            format!("{} {} {}", r.text, lang, lang)
        })
        .collect();
    Tfidf::build(&texts, 4096).1
}

fn c(c: &mut Criterion) {
    let mut g = c.benchmark_group("universe");
    let v10k = vecs_for(10_000);
    let texts_hint = 10_000;

    g.bench_function("tfidf_build_10k_texts", |b| {
        // Tfidf::build seul (échantillon de texts re-générés déterministe)
        let repos = synth_repos(texts_hint);
        let texts: Vec<String> = repos.iter().map(|r| r.text.clone()).collect();
        b.iter(|| {
            let (t, v) = Tfidf::build(std::hint::black_box(&texts), 4096);
            std::hint::black_box((t, v.len()));
        })
    });

    g.bench_function("cosine_10k_pairs", |b| {
        b.iter(|| {
            let mut acc = 0.0f32;
            for i in 0..10_000usize {
                acc += cosine(&v10k[i], &v10k[(i * 7 + 1) % 10_000]);
            }
            std::hint::black_box(acc);
        })
    });

    g.bench_function("index_build_10k", |b| {
        b.iter(|| std::hint::black_box(SparseIndex::build(std::hint::black_box(&v10k))))
    });

    g.finish();

    // kNN via index inversé — paliers de l'audit : 1 000 / 10 000 / 100 000
    let mut knn = c.benchmark_group("universe_knn");
    for (label, n, k) in [
        ("knn_graph_1k_k8", 1_000usize, 8usize),
        ("knn_graph_10k_k8", 10_000, 8),
    ] {
        let v = vecs_for(n);
        knn.sample_size(30);
        knn.bench_function(label, |b| {
            b.iter(|| std::hint::black_box(knn_graph(std::hint::black_box(&v), k, 0.10)))
        });
    }
    let v100k = vecs_for(100_000);
    knn.sample_size(10);
    knn.bench_function("knn_graph_100k_k8", |b| {
        b.iter(|| std::hint::black_box(knn_graph(std::hint::black_box(&v100k), 8, 0.10)))
    });
    knn.finish();

    // layout complet : features + graphe + k-means
    let repos2k = synth_repos(2_000);
    let mut gl = c.benchmark_group("universe_layout");
    gl.sample_size(10);
    gl.bench_function("layout_universe_2k", |b| {
        b.iter(|| std::hint::black_box(layout_universe(std::hint::black_box(&repos2k))))
    });
    gl.bench_function("feature_space_10k", |b| {
        let repos10k = synth_repos(10_000);
        b.iter(|| std::hint::black_box(build_feature_space(std::hint::black_box(&repos10k))))
    });
    gl.finish();
}

criterion_group!(benches, c);
criterion_main!(benches);
