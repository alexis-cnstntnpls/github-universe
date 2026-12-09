//! Serveur API GitHub Universe : REST + fichiers statiques de apps/web/dist.

use anyhow::{Context, Result};
use axum::Router;
use gu_api::{AppState, router};
use std::net::SocketAddr;
use tower_http::compression::CompressionLayer;
use tower_http::cors::{AllowOrigin, CorsLayer};
use tower_http::services::{ServeDir, ServeFile};

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::from_default_env()
                .add_directive(tracing::Level::INFO.into()),
        )
        .init();
    let database_url = std::env::var("DATABASE_URL")
        .unwrap_or_else(|_| "postgres://gu:gu-universe@127.0.0.1:5432/github_universe".into());
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(16)
        .connect(&database_url)
        .await
        .context("connexion PostgreSQL")?;
    // Migrations auto-appliquées au démarrage (idempotent : sqlx garde la
    // trace dans _sqlx_migrations). Un « git pull » suivi d'un redémarrage ne
    // doit JAMAIS casser l'API faute d'une colonne manquante.
    sqlx::migrate!("../../migrations")
        .run(&pool)
        .await
        .context("migrations SQL (dossier migrations/) — base en lecture seule ?")?;
    tracing::info!("migrations à jour");
    let token = std::env::var("GITHUB_TOKEN")
        .ok()
        .map(|t| t.trim().to_owned())
        .filter(|t| !t.is_empty());
    if token.is_none() {
        tracing::warn!("GITHUB_TOKEN absent : rafraîchissement live limité à 60 requêtes/h");
    }
    let state = AppState { pool, token };

    let api = router(state);
    // fichiers statiques du frontend (build Vite), fallback sur index.html (SPA)
    let static_dir = std::env::var("GU_STATIC_DIR").unwrap_or_else(|_| "apps/web/dist".to_string());
    // SPA : toute route inconnue sert index.html
    let serve = ServeDir::new(&static_dir)
        .append_index_html_on_directories(true)
        .not_found_service(ServeFile::new(format!("{static_dir}/index.html")));
    let app = Router::new()
        .merge(api)
        .fallback_service(serve)
        .layer(axum::middleware::from_fn(cache_headers))
        .layer(cors_layer())
        // WASM (~580 Ko), JSON et JS compressés : ~3× moins de transfert au chargement.
        .layer(CompressionLayer::new());

    let addr: SocketAddr = std::env::var("GU_ADDR")
        .ok()
        .and_then(|a| a.parse().ok())
        .unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], 8080)));
    tracing::info!("GitHub Universe API sur http://{addr} (static: {static_dir})");
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app).await?;
    Ok(())
}

/// Assets Vite hachés : immuables (cache 1 an). Le reste (index.html, WASM
/// non haché, API) est revalidé à chaque chargement pour ne jamais servir un
/// moteur périmé après un rebuild.
async fn cache_headers(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let immutable = req.uri().path().starts_with("/assets/");
    let mut res = next.run(req).await;
    let value = if immutable {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    if !res.headers().contains_key(axum::http::header::CACHE_CONTROL) {
        res.headers_mut().insert(
            axum::http::header::CACHE_CONTROL,
            axum::http::HeaderValue::from_static(value),
        );
    }
    res
}

/// CORS : le frontend GitHub Pages (autre origine) lit l'API en GET.
/// `GU_CORS_ORIGINS` = liste séparée par des virgules, ex.
/// `https://alexis-cnstntnpls.github.io`. Absent = même origine uniquement.
fn cors_layer() -> CorsLayer {
    let origins: Vec<axum::http::HeaderValue> = std::env::var("GU_CORS_ORIGINS")
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|o| !o.is_empty())
        .filter_map(|o| o.parse().ok())
        .collect();
    if !origins.is_empty() {
        tracing::info!("CORS autorisé pour {origins:?}");
    }
    CorsLayer::new()
        .allow_origin(AllowOrigin::list(origins))
        .allow_methods([axum::http::Method::GET])
        .max_age(std::time::Duration::from_secs(86_400))
}
