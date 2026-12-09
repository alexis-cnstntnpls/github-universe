//! Tests d'intégration de l'API gu-api contre une vraie base PostgreSQL.
//!
//! Prérequis : une base disponible via `DATABASE_URL`
//! (ex. `postgres://gu:gu-universe@127.0.0.1:5432/github_universe`).
//! Les migrations sont appliquées sur une base de test dédiée :
//!   docker run -d --name gu-pg-test -e POSTGRES_PASSWORD=test -e POSTGRES_USER=gu \
//!     -e POSTGRES_DB=gu_test -p 5433:5432 postgres:16
//!   DATABASE_URL=postgres://gu:test@127.0.0.1:5433/gu_test cargo test -p gu-api --test api
//!
//! Le test insère des données RÉELLES minimales (métadonnées GitHub connues
//! publiquement) puis vérifie les endpoints un par un.

#![cfg(feature = "integration")]

use axum::body::Body;
use axum::http::{Request, StatusCode};
use gu_api::{AppState, router};
use gu_data_model::wire::{HEADER_SIZE, RegionTile};
use sqlx::postgres::PgPoolOptions;
use tower::ServiceExt; // oneshot

/// Les tests partagent la même base de test : on les sérialise.
static DB_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn test_pool() -> sqlx::PgPool {
    let url =
        std::env::var("DATABASE_URL").expect("DATABASE_URL requis pour les tests d'intégration");
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await
        .expect("connexion à la base de test");
    sqlx::migrate!("../../migrations")
        .run(&pool)
        .await
        .expect("migrations");
    pool
}

/// Insère deux repos aux métadonnées réelles publiques (react, serde) + un nœud.
async fn seed(pool: &sqlx::PgPool) {
    for (t,) in [
        ("relations",),
        ("repo_events_hourly",),
        ("nodes",),
        ("clusters",),
        ("communities",),
        ("repos",),
    ] {
        sqlx::query(match t {
            "relations" => "DELETE FROM relations",
            "repo_events_hourly" => "DELETE FROM repo_events_hourly",
            "nodes" => "DELETE FROM nodes",
            "clusters" => "DELETE FROM clusters",
            "communities" => "DELETE FROM communities",
            _ => "DELETE FROM repos",
        })
        .execute(pool)
        .await
        .unwrap();
    }
    // Données publiques connues (GitHub REST, valeurs réelles au 2026-11) :
    let js_id = gu_data_model::language_id("JavaScript") as i32;
    let rs_id = gu_data_model::language_id("Rust") as i32;
    sqlx::query(
        r#"INSERT INTO repos (id, name_with_owner, owner, name, description, language, language_id,
                              topics, stars, forks, open_issues, watchers, size_kb, created_at, last_push_at,
                              gh_updated_at, html_url, activity_score, stars_gained_24h, stars_gained_7d,
                              community_id, cluster_id, pos, size_log, flags, fetched_at, enriched)
           VALUES
           (145868156,'facebook/react','facebook','react','A declarative, component-based UI library.','JavaScript',$1,
            '["ui","frontend","react"]'::jsonb, 252815, 47000, 1200, 252815, 90000,
            '2013-05-24T16:15:54Z','2026-11-24T00:00:00Z','2026-11-24T00:00:00Z',
            'https://github.com/facebook/react', 0.9, 120, 900, 1, 1,
            ARRAY[1000.0::double precision, 2000.0, 3000.0], 12.5, 24, now(), true),
           (14367737,'serde-rs/serde','serde-rs','serde','A serialization framework for Rust.','Rust',$2,
            '["serde","serialization"]'::jsonb, 11000, 1500, 120, 11000, 5000,
            '2014-12-29T15:39:13Z','2026-11-23T00:00:00Z','2026-11-24T00:00:00Z',
            'https://github.com/serde-rs/serde', 0.5, 5, 40, 2, 2,
            ARRAY[-1000.0::double precision, 500.0, -2500.0], 10.0, 8, now(), true)"#,
    )
    .bind(js_id)
    .bind(rs_id)
    .execute(pool).await.unwrap();
    sqlx::query(
        r#"INSERT INTO communities (id, name, color, center, radius, shape, repo_count)
           VALUES (1,'javascript','#f1e05a', ARRAY[1000.0::double precision,2000.0,3000.0], 500000.0, 'spiral', 1),
                  (2,'rust','#dea584', ARRAY[-1000.0::double precision,500.0,-2500.0], 400000.0, 'elliptical', 1)"#,
    ).execute(pool).await.unwrap();
    sqlx::query(
        r#"INSERT INTO nodes (code, depth, anchor, half_size, count, centroid, color, activity)
           VALUES (0, 0, ARRAY[0.0::double precision,0.0,0.0], 2000000.0, 2,
                   ARRAY[0.0::double precision,1250.0,250.0], 0x8888ff, 0.7)"#,
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO repo_events_hourly (repo_id, hour, stars, pushes, forks, prs, issues, releases)
         VALUES (145868156, '2026-11-24 00:00:00+00'::timestamptz, 120, 30, 2, 5, 8, 1)",
    ).execute(pool).await.unwrap();
    sqlx::query(
        "INSERT INTO relations (a, b, kind, weight) VALUES (145868156, 14367737, 'similar', 0.42)",
    )
    .execute(pool)
    .await
    .unwrap();
}

async fn get(app: axum::Router, uri: &str) -> (StatusCode, Vec<u8>) {
    let resp = app
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap()
        .to_vec();
    (status, bytes)
}

#[tokio::test]
async fn api_meta_stats_galaxies() {
    let _g = DB_LOCK.lock().await;
    let pool = test_pool().await;
    seed(&pool).await;
    let app = router(AppState {
        pool: pool.clone(),
        token: None,
    });

    let (st, body) = get(app.clone(), "/api/meta").await;
    assert_eq!(st, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["total_repos"], 2);
    assert_eq!(v["total_galaxies"], 2);
    assert_eq!(v["format_version"], 1);
    assert!(v["universe_half_extent"].as_f64().unwrap() > 0.0);
    let src = v["source"].as_str().unwrap();
    assert!(src.contains("GitHub"), "source réelle attendue, got: {src}");

    let (st, body) = get(app.clone(), "/api/stats").await;
    assert_eq!(st, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["repos_indexed"], 2);
    assert_eq!(v["events_processed"], 166); // 120+30+2+5+8+1
    let langs = v["top_languages"].as_array().unwrap();
    assert!(langs.iter().any(|l| l["language"] == "JavaScript"));
    // fenêtre 7 j non couverte (1 seule heure ingérée) : classement vidé,
    // couverture exposée — pas de tendance fabriquée
    assert_eq!(v["fastest_growing_7d"].as_array().unwrap().len(), 0);
    assert_eq!(v["data_coverage"]["hours_ingested"], 1);
    assert_eq!(v["data_coverage"]["covered_7d"], false);

    let (st, body) = get(app, "/api/galaxies").await;
    assert_eq!(st, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let g = v.as_array().unwrap();
    assert_eq!(g.len(), 2);
    assert!(g.iter().any(|x| x["label"] == "rust"));
}

#[tokio::test]
async fn api_region_binary_gur1() {
    let _g = DB_LOCK.lock().await;
    let pool = test_pool().await;
    seed(&pool).await;
    let app = router(AppState {
        pool: pool.clone(),
        token: None,
    });

    // Nœud racine connu : tuile binaire GUR1 valide.
    let (st, body) = get(app.clone(), "/api/region?depth=0&code=0").await;
    assert_eq!(st, StatusCode::OK);
    let tile = RegionTile::decode(&body).expect("décodage GUR1");
    assert_eq!(tile.depth, 0);
    assert!(
        tile.stars.len() + tile.aggs.len() >= 1,
        "au moins un objet à la racine"
    );
    // Toutes les étoiles ont une position finie et un id GitHub valide.
    for s in &tile.stars {
        assert!(s.id > 0);
        assert!(s.pos.iter().all(|p| p.is_finite()));
    }

    // Nœud inconnu : 404.
    let (st, _) = get(app, "/api/region?depth=9&code=999999").await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // La taille du header est bien HEADER_SIZE.
    assert!(body.len() >= HEADER_SIZE);
}

#[tokio::test]
async fn api_repo_detail_and_search() {
    let _g = DB_LOCK.lock().await;
    let pool = test_pool().await;
    seed(&pool).await;
    let app = router(AppState {
        pool: pool.clone(),
        token: None,
    });

    let (st, body) = get(app.clone(), "/api/repo/145868156").await;
    assert_eq!(st, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["name"], "facebook/react");
    assert_eq!(v["stars"], 252815);
    assert_eq!(v["language"], "JavaScript");
    // Fenêtre 7 j NON couverte (une seule heure d'événements dans la base de
    // test) : la valeur est maintenant honnêtement indisponible, pas 900.
    assert_eq!(v["growth_7d"], serde_json::Value::Null);
    assert!(v["data_coverage"]["hours_ingested"].as_i64().unwrap() >= 1);
    assert!(v["pos"].as_array().unwrap().len() == 3);
    assert!(v["html_url"] == "https://github.com/facebook/react");

    let (st, _) = get(app.clone(), "/api/repo/999999999999").await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, body) = get(app, "/api/search?q=react").await;
    assert_eq!(st, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let hits = v["hits"].as_array().unwrap();
    assert!(!hits.is_empty());
    assert_eq!(
        hits[0]["name"], "facebook/react",
        "le plus populaire d'abord"
    );
    assert!(hits[0]["score"].as_f64().unwrap() > 0.0);
}
