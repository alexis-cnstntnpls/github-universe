//! Serveur API GitHub Universe : REST + fichiers statiques de apps/web/dist.

use anyhow::{Context, Result};
use axum::Router;
use gu_api::{router, AppState};
use std::net::SocketAddr;
use tower_http::services::{ServeDir, ServeFile};

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env().add_directive(tracing::Level::INFO.into()))
        .init();
    let database_url = std::env::var("DATABASE_URL")
        .unwrap_or_else(|_| "postgres://gu:gu-universe@127.0.0.1:5432/github_universe".into());
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(16)
        .connect(&database_url)
        .await
        .context("connexion PostgreSQL")?;
    let token = std::env::var("GITHUB_TOKEN").ok();
    let state = AppState { pool, token };

    let api = router(state);
    // fichiers statiques du frontend (build Vite), fallback sur index.html (SPA)
    let static_dir = std::env::var("GU_STATIC_DIR")
        .unwrap_or_else(|_| "apps/web/dist".to_string());
    // SPA : toute route inconnue sert index.html
    let serve = ServeDir::new(&static_dir)
        .append_index_html_on_directories(true)
        .not_found_service(ServeFile::new(format!("{static_dir}/index.html")));
    let app = Router::new()
        .merge(api)
        .fallback_service(serve);

    let addr = SocketAddr::from(([127, 0, 0, 1], 8080));
    tracing::info!("GitHub Universe API sur http://{addr} (static: {static_dir})");
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app).await?;
    Ok(())
}
