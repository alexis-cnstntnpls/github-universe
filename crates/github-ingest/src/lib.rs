//! # gu-github-ingest
//!
//! Ingestion de données GitHub **réelles** :
//! - **GH Archive** (https://data.gharchive.org, sans authentification) pour les
//!   événements publics horaires (stars, pushes, forks, PRs, issues, releases) ;
//! - **API REST GitHub** (search + repos + readme), avec gestion des rate limits
//!   et jeton optionnel `GITHUB_TOKEN` ;
//! - pipeline de **normalisation → scoring → clustering → positionnement spatial**
//!   persistant en PostgreSQL.
//!
//! Aucune statistique n'est inventée : les champs inconnus restent NULL.

pub mod gharchive;
pub mod pipeline;
pub mod rest;

pub use pipeline::{run_enrich, EnrichOptions, EnrichReport, run_layout, run_score};

/// Calcule le score d'activité 0..1 à partir des compteurs horaires récents.
/// Pondération réelle : un star vaut plus qu'un push, etc. — normalisé par log.
pub fn activity_score(events_24h: u64, stars_24h: i64) -> f32 {
    let raw = events_24h as f64 + stars_24h.max(0) as f64 * 3.0;
    if raw <= 0.0 {
        return 0.0;
    }
    ((raw.ln() / 9.0).min(1.0)) as f32 // ~8100 événements/jour → 1.0
}

/// Croissance relative log sur 7 jours, clampée 0..6 (utilisée pour la luminosité).
pub fn growth_score(stars: u64, stars_gained_7d: i64) -> f32 {
    if stars == 0 || stars_gained_7d <= 0 {
        return 0.0;
    }
    let rel = stars_gained_7d as f64 / (stars as f64 + 1.0);
    (rel * 20.0).ln().max(0.0).min(6.0) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activity_score_monotone_and_bounded() {
        assert_eq!(activity_score(0, 0), 0.0);
        let a = activity_score(10, 0);
        let b = activity_score(1000, 0);
        let c = activity_score(1000, 500);
        assert!(a < b && b < c);
        assert!(c <= 1.0);
    }

    #[test]
    fn growth_score_bounds() {
        assert_eq!(growth_score(1000, 0), 0.0);
        assert_eq!(growth_score(0, 5), 0.0);
        let g = growth_score(1000, 200); // +20% en 7j
        assert!(g > 0.0 && g <= 6.0);
    }
}
