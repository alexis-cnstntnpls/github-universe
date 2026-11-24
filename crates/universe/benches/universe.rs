//! Benches du pipeline univers : TF-IDF, cosinus, graphe kNN, layout complet.
//! Données synthétiques clairement identifiées (bench moteur uniquement).
//! Lancer : cargo bench -p gu-universe

use criterion::{criterion_group, criterion_main, Criterion};
use gu_universe::{cosine, knn_graph, layout_universe, RepoFeatures, Tfidf};

fn synth_repos(n: usize) -> Vec<RepoFeatures> {
    use rand::rngs::StdRng;
    use rand::{RngExt, SeedableRng};
    let mut r = StdRng::seed_from_u64(7);
    let words = ["rust", "web", "api", "ml", "ai", "data", "cli", "game", "db", "security", "devops", "ui"];
    (0..n)
        .map(|i| {
            let mut text = String::new();
            for _ in 0..40 {
                text.push_str(words[r.random_range(0..words.len())]);
                text.push(' ');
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

fn c(c: &mut Criterion) {
    let mut g = c.benchmark_group("universe");
    let repos = synth_repos(10_000);
    let texts: Vec<String> = repos.iter().map(|r| r.text.clone()).collect();

    g.bench_function("tfidf_build_10k_texts", |b| {
        b.iter(|| {
            let (t, v) = Tfidf::build(std::hint::black_box(&texts), 4096);
            std::hint::black_box((t, v.len()));
        })
    });

    let (tf, vecs) = Tfidf::build(&texts, 4096);
    g.bench_function("cosine_10k_pairs", |b| {
        b.iter(|| {
            let mut acc = 0.0f32;
            for i in 0..10_000usize {
                acc += cosine(&vecs[i], &vecs[(i * 7 + 1) % 10_000]);
            }
            std::hint::black_box(acc);
        })
    });

    g.bench_function("knn_graph_1k_k8", |b| {
        let v: Vec<_> = vecs[..1000].to_vec();
        b.iter(|| std::hint::black_box(knn_graph(std::hint::black_box(&v), 8, 0.10)))
    });

    g.finish();

    // layout complet : pipeline lourd (TF-IDF + kNN + k-means) — 2k repos, échantillons réduits
    let repos2k = synth_repos(2_000);
    let mut gl = c.benchmark_group("universe_layout");
    gl.sample_size(10);
    gl.bench_function("layout_universe_2k", |b| {
        b.iter(|| std::hint::black_box(layout_universe(std::hint::black_box(&repos2k))))
    });
    gl.finish();
}

criterion_group!(benches, c);
criterion_main!(benches);
