//! Téléchargement et parsing des fichiers horaires GH Archive
//! (`https://data.gharchive.org/YYYY-MM-DD-H.json.gz`, gzip de lignes JSON).

use anyhow::{Context, Result};
use flate2::read::GzDecoder;
use serde::Deserialize;
use std::collections::HashMap;
use std::io::Read;

/// Événement agrégé par repo pour une heure.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HourlyEvents {
    pub stars: i64,
    pub pushes: i64,
    pub forks: i64,
    pub prs: i64,
    pub issues: i64,
    pub releases: i64,
}

#[derive(Debug, Deserialize)]
struct GhEvent {
    #[serde(rename = "type")]
    kind: String,
    repo: Option<GhRepo>,
    action: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GhRepo {
    id: u64,
    name: String, // "owner/repo"
}

/// Parse une ligne JSON GH Archive. Retourne (repo_id, name, kind, counted).
/// `counted` = true si l'événement est comptabilisé (WatchEvent = star, etc.).
pub fn parse_event_line(line: &str) -> Option<(u64, String, &'static str, bool)> {
    let ev: GhEvent = serde_json::from_str(line).ok()?;
    let repo = ev.repo?;
    let (kind, counted) = match ev.kind.as_str() {
        "WatchEvent" => ("star", true), // un WatchEvent = un star (★)
        "PushEvent" => ("push", true),
        "ForkEvent" => ("fork", true),
        "PullRequestEvent" => {
            let opened = ev.action.as_deref() == Some("opened");
            ("pr", opened)
        }
        "IssuesEvent" => {
            let opened = ev.action.as_deref() == Some("opened");
            ("issue", opened)
        }
        "ReleaseEvent" => ("release", true),
        _ => ("other", false),
    };
    Some((repo.id, repo.name, kind, counted))
}

/// Agrège un fichier horaire complet (contenu décompressé) :
/// map (repo_id, name) -> événements.
pub fn aggregate_hour(content: &str) -> HashMap<(u64, String), HourlyEvents> {
    let mut out: HashMap<(u64, String), HourlyEvents> = HashMap::new();
    for line in content.lines() {
        let Some((id, name, kind, counted)) = parse_event_line(line) else { continue };
        if !counted {
            continue;
        }
        let e = out.entry((id, name)).or_default();
        match kind {
            "star" => e.stars += 1,
            "push" => e.pushes += 1,
            "fork" => e.forks += 1,
            "pr" => e.prs += 1,
            "issue" => e.issues += 1,
            "release" => e.releases += 1,
            _ => {}
        }
    }
    out
}

/// Télécharge et agrège une heure donnée. Renvoie la map agrégée.
pub async fn fetch_hour(client: &reqwest::Client, year: i32, month: u32, day: u32, hour: u32) -> Result<HashMap<(u64, String), HourlyEvents>> {
    let url = format!("https://data.gharchive.org/{year:04}-{month:02}-{day:02}-{hour:02}.json.gz");
    let resp = client.get(&url).send().await.with_context(|| format!("GET {url}"))?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(HashMap::new()); // heure non archivée (trop récente)
    }
    let resp = resp.error_for_status().with_context(|| format!("GET {url}"))?;
    let bytes = resp.bytes().await?;
    let mut gz = GzDecoder::new(&bytes[..]);
    let mut content = String::new();
    gz.read_to_string(&mut content).context("décompression gzip")?;
    Ok(aggregate_hour(&content))
}

/// Itère les heures entre deux dates (inclus, ordre chronologique).
pub fn hours_between(from: chrono::NaiveDate, to: chrono::NaiveDate) -> Vec<(i32, u32, u32, u32)> {
    let mut out = Vec::new();
    let mut d = from;
    while d <= to {
        for h in 0..24 {
            use chrono::Datelike;
            out.push((d.year(), d.month(), d.day(), h));
        }
        d += chrono::Duration::days(1);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_watch_event() {
        let line = r#"{"type":"WatchEvent","repo":{"id":10270250,"name":"torvalds/linux"},"actor":{"login":"x"}}"#;
        let (id, name, kind, counted) = parse_event_line(line).unwrap();
        assert_eq!(id, 10270250);
        assert_eq!(name, "torvalds/linux");
        assert_eq!(kind, "star");
        assert!(counted);
    }

    #[test]
    fn parse_pr_closed_not_counted() {
        let line = r#"{"type":"PullRequestEvent","action":"closed","repo":{"id":1,"name":"a/b"}}"#;
        let (_, _, kind, counted) = parse_event_line(line).unwrap();
        assert_eq!(kind, "pr");
        assert!(!counted);
    }

    #[test]
    fn aggregate_counts() {
        let content = concat!(
            r#"{"type":"WatchEvent","repo":{"id":1,"name":"a/b"}}"#, "\n",
            r#"{"type":"WatchEvent","repo":{"id":1,"name":"a/b"}}"#, "\n",
            r#"{"type":"PushEvent","repo":{"id":1,"name":"a/b"}}"#, "\n",
            r#"{"type":"CreateEvent","repo":{"id":2,"name":"c/d"}}"#, "\n",
        );
        let agg = aggregate_hour(content);
        let e = &agg[&(1, "a/b".to_string())];
        assert_eq!(e.stars, 2);
        assert_eq!(e.pushes, 1);
        assert!(!agg.contains_key(&(2, "c/d".to_string())));
    }

    #[test]
    fn hours_range() {
        let from = chrono::NaiveDate::from_ymd_opt(2026, 11, 23).unwrap();
        let to = chrono::NaiveDate::from_ymd_opt(2026, 11, 24).unwrap();
        assert_eq!(hours_between(from, to).len(), 48);
    }
}
