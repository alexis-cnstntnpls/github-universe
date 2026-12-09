//! Test d'intégration : l'import GH Archive est IDEMPOTENT.
//!
//! Deux imports identiques de la même heure doivent produire EXACTEMENT les
//! mêmes totaux (aucun double comptage), et un ré-import doit REMPLACER les
//! agrégats plutôt que de les additionner.
//!
//! Base dédiée (créée à la volée) pour ne pas gêner les autres tests :
//!   DATABASE_URL=postgres://gu:test@127.0.0.1:5433/gu_test \
//!     cargo test -p gu-github-ingest --features integration --test gharchive_idempotent

#![cfg(feature = "integration")]

use gu_github_ingest::gharchive::{HourlyEvents, RepoHourly};
use gu_github_ingest::pipeline::{HourStatus, hour_status_for_test};
use sqlx::{PgPool, Row};

/// Les tests partagent la même base : on les sérialise.
static DB_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Connexion à la base dédiée `gu_test_ingest` (créée si absente).
async fn test_pool() -> PgPool {
    let base =
        std::env::var("DATABASE_URL").expect("DATABASE_URL requis pour les tests d'intégration");
    let opts: sqlx::postgres::PgConnectOptions = base.parse().expect("URL PostgreSQL");
    // base d'administration pour CREATE DATABASE
    let admin = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect_with(opts.clone().database("postgres"))
        .await
        .expect("connexion admin");
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pg_database WHERE datname = 'gu_test_ingest')",
    )
    .fetch_one(&admin)
    .await
    .expect("pg_database");
    if !exists {
        // base jetable de test : isolation totale des autres tests
        sqlx::query("CREATE DATABASE gu_test_ingest")
            .execute(&admin)
            .await
            .expect("CREATE DATABASE gu_test_ingest");
    }
    admin.close().await;
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect_with(opts.clone().database("gu_test_ingest"))
        .await
        .expect("connexion gu_test_ingest");
    sqlx::migrate!("../../migrations")
        .run(&pool)
        .await
        .expect("migrations");
    // repart d'un état vide : supprime les données de tests précédents
    // (SQL statique, pas de string dynamique)
    sqlx::query("DELETE FROM repo_events_hourly")
        .execute(&pool)
        .await
        .expect("purge events");
    sqlx::query("DELETE FROM ingest_hours")
        .execute(&pool)
        .await
        .expect("purge heures");
    sqlx::query("DELETE FROM repos")
        .execute(&pool)
        .await
        .expect("purge repos");
    pool
}

fn agg_hour() -> std::collections::HashMap<u64, RepoHourly> {
    let mut m = std::collections::HashMap::new();
    m.insert(
        10270250,
        RepoHourly {
            name: "torvalds/linux".to_string(),
            events: HourlyEvents {
                stars: 3,
                pushes: 2,
                commits: 7,
                forks: 1,
                prs: 2,
                issues: 1,
                releases: 0,
            },
        },
    );
    m.insert(
        11774252,
        RepoHourly {
            name: "facebook/react".to_string(),
            events: HourlyEvents {
                stars: 12,
                pushes: 1,
                commits: 4,
                forks: 2,
                prs: 3,
                issues: 5,
                releases: 1,
            },
        },
    );
    m
}

async fn totals(pool: &PgPool) -> (i64, i64, i64, i64, i64, i64, i64, i64) {
    let r = sqlx::query(
        "SELECT COALESCE(SUM(stars),0) s, COALESCE(SUM(pushes),0) p, COALESCE(SUM(commits),0) c,
                COALESCE(SUM(forks),0) f, COALESCE(SUM(prs),0) pr, COALESCE(SUM(issues),0) i,
                COALESCE(SUM(releases),0) re, COUNT(*) n
         FROM repo_events_hourly",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    (
        r.get::<i64, _>("s"),
        r.get::<i64, _>("p"),
        r.get::<i64, _>("c"),
        r.get::<i64, _>("f"),
        r.get::<i64, _>("pr"),
        r.get::<i64, _>("i"),
        r.get::<i64, _>("re"),
        r.get::<i64, _>("n"),
    )
}

#[tokio::test]
async fn deux_imports_identiques_donnent_les_memes_totaux() {
    let _lock = DB_LOCK.lock().await;
    let pool = test_pool().await;
    let hour = chrono::DateTime::parse_from_rfc3339("2026-11-23T14:00:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc);

    // import 1
    gu_github_ingest::pipeline::persist_hour(&pool, hour, &agg_hour())
        .await
        .expect("import 1");
    let after_one = totals(&pool).await;

    // import 2 STRICTEMENT IDENTIQUE : le pipeline remplace au lieu d'additionner
    gu_github_ingest::pipeline::persist_hour(&pool, hour, &agg_hour())
        .await
        .expect("import 2 (ré-import)");
    let after_two = totals(&pool).await;

    assert_eq!(
        after_one, after_two,
        "réimporter une heure ne doit RIEN changer"
    );
    assert_eq!(after_one.7, 2, "2 repos agrégés");
    assert_eq!(after_one.0, 15, "3 + 12 stars");
    assert_eq!(after_one.1, 3, "2 + 1 push events");
    assert_eq!(after_one.2, 11, "7 + 4 commits réels");
    assert_eq!(after_one.3, 3, "forks");
    assert_eq!(after_one.4, 5, "prs opened");
    assert_eq!(after_one.5, 6, "issues opened");
    assert_eq!(after_one.6, 1, "releases");

    // l'heure est marquée complete → un prochain run la SAUTE
    assert_eq!(
        hour_status_for_test(&pool, hour).await,
        Some(HourStatus::Complete),
        "statut complete après import"
    );
}

#[tokio::test]
async fn reimport_donnees_corrigees_remplace_les_agregats() {
    let _lock = DB_LOCK.lock().await;
    let pool = test_pool().await;
    let hour = chrono::DateTime::parse_from_rfc3339("2026-11-23T15:00:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc);

    // un premier import PARTIEL (exécution interrompue) a laissé 99 stars
    let mut partial = std::collections::HashMap::new();
    partial.insert(
        10270250,
        RepoHourly {
            name: "torvalds/linux".to_string(),
            events: HourlyEvents {
                stars: 99,
                ..Default::default()
            },
        },
    );
    gu_github_ingest::pipeline::persist_hour(&pool, hour, &partial)
        .await
        .expect("import partiel");

    // ré-import avec les données complètes : le 99 doit DISPARAÎTRE
    gu_github_ingest::pipeline::persist_hour(&pool, hour, &agg_hour())
        .await
        .expect("ré-import complet");
    let t = totals(&pool).await;
    assert_eq!(t.7, 2, "l'ancien agrégat est remplacé, pas fusionné");
    assert_eq!(t.0, 15, "plus de 99 stars fantômes");
    assert_eq!(t.2, 11, "commits réels");
}

#[tokio::test]
async fn renommage_de_repo_est_propage() {
    let _lock = DB_LOCK.lock().await;
    let pool = test_pool().await;
    let hour = chrono::DateTime::parse_from_rfc3339("2026-11-23T16:00:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    // import 1 : ancien nom
    let mut a = std::collections::HashMap::new();
    a.insert(
        42,
        RepoHourly {
            name: "old-owner/renamed".to_string(),
            events: HourlyEvents {
                stars: 5,
                ..Default::default()
            },
        },
    );
    gu_github_ingest::pipeline::persist_hour(&pool, hour, &a)
        .await
        .unwrap();
    // import 2 : MÊME id GitHub, nouveau nom (renommage réel)
    let mut b = std::collections::HashMap::new();
    b.insert(
        42,
        RepoHourly {
            name: "new-owner/renamed".to_string(),
            events: HourlyEvents {
                stars: 5,
                ..Default::default()
            },
        },
    );
    gu_github_ingest::pipeline::persist_hour(&pool, hour, &b)
        .await
        .unwrap();

    let row = sqlx::query("SELECT name_with_owner, owner, name, html_url FROM repos WHERE id = 42")
        .fetch_one(&pool)
        .await
        .expect("repo 42");
    assert_eq!(row.get::<String, _>("name_with_owner"), "new-owner/renamed");
    assert_eq!(row.get::<String, _>("owner"), "new-owner");
    assert_eq!(row.get::<String, _>("name"), "renamed");
    assert_eq!(
        row.get::<String, _>("html_url"),
        "https://github.com/new-owner/renamed"
    );
    let t = totals(&pool).await;
    assert_eq!(t.7, 1, "une seule ligne d'événement pour le repo renommé");
}
