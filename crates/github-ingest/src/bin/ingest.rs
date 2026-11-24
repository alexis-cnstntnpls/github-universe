//! CLI d'ingestion GitHub Universe.
//!
//! ```sh
//! gu-ingest gharchive --from 2026-11-20 --to 2026-11-24
//! gu-ingest score
//! gu-ingest enrich --top 300 [--readme] [--token-env GITHUB_TOKEN]
//! gu-ingest layout
//! ```

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use gu_github_ingest::pipeline;

#[derive(Parser)]
#[command(name = "gu-ingest", about = "Ingestion des données GitHub réelles pour GitHub Universe")]
struct Cli {
    /// URL PostgreSQL (défaut: variable DATABASE_URL ou postgres://gu:gu-universe@127.0.0.1:5432/github_universe)
    #[arg(long, global = true, env = "DATABASE_URL", default_value = "postgres://gu:gu-universe@127.0.0.1:5432/github_universe")]
    database_url: String,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Ingère les événements GH Archive entre deux dates (UTC).
    Gharchive {
        #[arg(long)]
        from: String,
        #[arg(long)]
        to: String,
    },
    /// Recalcule les scores d'activité/croissance depuis les événements stockés.
    Score,
    /// Enrichit les repos les plus populaires via l'API REST GitHub.
    Enrich {
        #[arg(long, default_value_t = 300)]
        top: usize,
        /// Nombre de top repos dont on récupère aussi le README (1 appel core chacun).
        #[arg(long, default_value_t = 0)]
        readme_top: usize,
        /// Nom de la variable d'environnement contenant le jeton GitHub (optionnel).
        #[arg(long, default_value = "GITHUB_TOKEN")]
        token_env: String,
    },
    /// Recalcule le layout de l'univers (clusters, positions, nœuds, relations).
    Layout,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env().add_directive(tracing::Level::INFO.into()))
        .init();
    let cli = Cli::parse();
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(8)
        .connect(&cli.database_url)
        .await
        .context("connexion PostgreSQL")?;

    match cli.cmd {
        Cmd::Gharchive { from, to } => {
            let from = chrono::NaiveDate::parse_from_str(&from, "%Y-%m-%d").context("--from au format AAAA-MM-JJ")?;
            let to = chrono::NaiveDate::parse_from_str(&to, "%Y-%m-%d").context("--to au format AAAA-MM-JJ")?;
            let stats = pipeline::run_gharchive(&pool, from, to).await?;
            println!(
                "OK: {hours} heures importées ({skipped} déjà complètes, {unavailable} non archivées, {errors} en erreur), {events} événements comptés, {repos} repos touchés",
                hours = stats.hours,
                skipped = stats.skipped,
                unavailable = stats.unavailable,
                errors = stats.errors,
                events = stats.events,
                repos = stats.repos_touched
            );
        }
        Cmd::Score => {
            let n = pipeline::run_score(&pool).await?;
            println!("OK: scores recalculés pour {n} repos");
        }
        Cmd::Enrich { top, readme_top, token_env } => {
            let token = std::env::var(&token_env).ok();
            if token.is_none() {
                tracing::warn!("pas de jeton {token_env} : rate limits réduits (60 req/h core, 10/min search)");
            }
            let n = pipeline::run_enrich(&pool, top, readme_top, token).await?;
            println!("OK: {n} repos enrichis");
        }
        Cmd::Layout => {
            let stats = pipeline::run_layout(&pool).await?;
            println!(
                "OK: {} repos, {} communautés, {} clusters, {} nœuds, {} relations",
                stats.repos, stats.communities, stats.clusters, stats.nodes, stats.relations
            );
        }
    }
    Ok(())
}
