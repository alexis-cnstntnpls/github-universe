//! CLI d'ingestion GitHub Universe.
//!
//! ```sh
//! gu-ingest gharchive --from 2026-11-20 --to 2026-11-24
//! gu-ingest score
//! gu-ingest enrich --target 1000 --max-search 30 --readme 100 [--updated-within 30]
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
        /// Re-télécharge et remplace les heures marquées `repaired = FALSE` (migration 006).
        #[arg(long, default_value_t = false)]
        repair: bool,
    },
    /// Recalcule les scores d'activité/croissance depuis les événements stockés.
    Score,
    /// Enrichit les métadonnées des repos via l'API REST GitHub — strates de
    /// popularité + activité récente + langages dominants, budgets bornés.
    Enrich {
        /// Nouveaux repos à enrichir ce run (0 : jusqu'aux budgets).
        #[arg(long, default_value_t = 1000)]
        target: usize,
        /// Budget maximal d'appels API search ce run (1 appel ≤ 100 repos).
        #[arg(long, default_value_t = 30)]
        max_search: usize,
        /// Budget d'appels API core pour les README ce run.
        #[arg(long, default_value_t = 100)]
        readme: usize,
        /// Ne cibler que les repos poussés ces N derniers jours (0 : pas de filtre).
        #[arg(long, default_value_t = 0)]
        updated_within: u32,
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
    // Migrations auto-appliquées avant TOUTE commande (idempotent) : une
    // base issue d'un déploiement précédent se met à jour toute seule.
    sqlx::migrate!("../../migrations")
        .run(&pool)
        .await
        .context("migrations SQL (dossier migrations/)")?;
    tracing::info!("base à jour (migrations appliquées)");

    match cli.cmd {
        Cmd::Gharchive { from, to, repair } => {
            let from = chrono::NaiveDate::parse_from_str(&from, "%Y-%m-%d").context("--from au format AAAA-MM-JJ")?;
            let to = chrono::NaiveDate::parse_from_str(&to, "%Y-%m-%d").context("--to au format AAAA-MM-JJ")?;
            let stats = pipeline::run_gharchive_with_repair(&pool, from, to, repair).await?;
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
        Cmd::Enrich { target, max_search, readme, updated_within, token_env } => {
            let token = std::env::var(&token_env).ok();
            if token.is_none() {
                tracing::warn!(
                    "pas de jeton {token_env} : rate limits réduits (60 req/h core, 10/min search)"
                );
            }
            let report = pipeline::run_enrich(
                &pool,
                &pipeline::EnrichOptions {
                    target,
                    max_search_calls: max_search,
                    readme_budget: readme,
                    updated_within_days: updated_within,
                },
                token,
            )
            .await?;
            println!(
                "OK enrich: {} nouveaux repos (+{} déjà enrichis rafraîchis) via {} appels search ; {} README ; {} erreurs",
                report.new_repos, report.already_enriched, report.search_calls, report.readme_fetched, report.errors
            );
            for (bucket, n) in &report.by_bucket {
                println!("  - {bucket}: {n} nouveaux");
            }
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
