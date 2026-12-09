//! Téléchargement et parsing des fichiers horaires GH Archive
//! (`https://data.gharchive.org/YYYY-MM-DD-H.json.gz`, gzip de lignes JSON).
//!
//! Sémantique de comptage (le schéma `repo_events_hourly` la reflète) :
//! - `WatchEvent`        → star (+1)          [l'action de star depuis 2012-08]
//! - `PushEvent`         → push (+1) et commits (+payload.size = vrais commits)
//! - `ForkEvent`         → fork (+1)
//! - `PullRequestEvent`  → pr (+1) uniquement si payload.action = "opened"
//!                          (closed/reopened ne créent pas de PR)
//! - `IssuesEvent`       → issue (+1) uniquement si payload.action = "opened"
//! - `ReleaseEvent`      → release (+1)
//!
//! Ces compteurs sont un SOUS-ENSEMBLE des types d'événements GitHub :
//! ils mesurent l'activité, pas le « total des événements GitHub ».
//!
//! IMPORTANT : GH Archive place `action` dans `payload`, jamais à la racine.
//! La décompression se fait en streaming (ligne à ligne) : le contenu
//! décompressé (souvent 100 Mo+/heure) n'est jamais matérialisé en mémoire.

use anyhow::{Context, Result};
use flate2::read::GzDecoder;
use serde_json::Value;
use std::collections::HashMap;
use std::io::{BufRead, BufReader};

/// Événements agrégés d'un repo pour une heure, avec son nom au moment du
/// DERNIER événement compté de l'heure (un repo renommé en cours d'heure
/// n'apparaît qu'une fois : la clé d'agrégation est l'identifiant GitHub,
/// stable, pas le nom).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RepoHourly {
    pub name: String,
    pub events: HourlyEvents,
}

/// Événement agrégé par repo pour une heure.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HourlyEvents {
    pub stars: i64,
    pub pushes: i64,
    pub commits: i64,
    pub forks: i64,
    pub prs: i64,
    pub issues: i64,
    pub releases: i64,
}

impl HourlyEvents {
    /// Nombre d'événements comptés (toutes catégories confondues).
    pub fn total(&self) -> i64 {
        self.stars + self.pushes + self.forks + self.prs + self.issues + self.releases
    }
}

/// Type détecté d'une ligne d'événement, avec le comptage associé.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventKind {
    Star,
    Push {
        commits: i64,
    },
    Fork,
    PrOpened,
    IssueOpened,
    Release,
    /// Événement reconnu mais volontairement non compté (fermeture, merge…)
    Ignored,
    /// Type d'événement hors périmètre (CreateEvent, DeleteEvent, …)
    Other,
}

/// Résultat d'une tentative de récupération d'une heure.
#[derive(Debug)]
pub enum HourFetch {
    /// Archive téléchargée et agrégée (peut être vide d'événements comptés).
    Aggregated(HashMap<u64, RepoHourly>),
    /// 404 : l'archive de cette heure n'existe pas (pas encore publiée).
    /// État distinct d'une erreur : sera retentée aux import suivants.
    Unavailable,
}

/// Extrait `action` imbriqué dans `payload` (GH Archive ne met JAMAIS action
/// à la racine). `path` = clés éventuellement plus profondes.
fn payload_action(payload: Option<&Value>) -> Option<&str> {
    payload?.get("action")?.as_str()
}

/// Parse une ligne JSON GH Archive → (repo_id, name, kind).
pub fn parse_event_line(line: &str) -> Option<(u64, String, EventKind)> {
    let ev: Value = serde_json::from_str(line).ok()?;
    let repo = ev.get("repo")?;
    let id = repo.get("id")?.as_u64()?;
    let name = repo.get("name")?.as_str()?.to_string();
    let kind = ev.get("type")?.as_str()?;
    let payload = ev.get("payload");

    let kind = match kind {
        "WatchEvent" => EventKind::Star, // un WatchEvent = un star (★)
        "PushEvent" => {
            // payload.size = nombre réel de commits poussés (plafonné à 250 par GitHub).
            // En son absence : fallback sur le tableau commits, sinon 1.
            let size = payload
                .and_then(|p| p.get("size"))
                .and_then(Value::as_i64)
                .or_else(|| {
                    payload
                        .and_then(|p| p.get("commits"))
                        .and_then(Value::as_array)
                        .map(|a| a.len() as i64)
                })
                .unwrap_or(1)
                .max(0);
            EventKind::Push { commits: size }
        }
        "ForkEvent" => EventKind::Fork,
        "PullRequestEvent" => match payload_action(payload) {
            Some("opened") => EventKind::PrOpened,
            _ => EventKind::Ignored, // closed / reopened : pas de nouvelle PR
        },
        "IssuesEvent" => match payload_action(payload) {
            Some("opened") => EventKind::IssueOpened,
            _ => EventKind::Ignored, // closed / reopened / labeled : pas de nouvelle issue
        },
        "ReleaseEvent" => EventKind::Release,
        _ => EventKind::Other,
    };
    Some((id, name, kind))
}

/// Incrémente l'agrégat d'un repo avec un événement parsé.
/// La clé est l'identifiant GitHub (stable) : un repo renommé en cours
/// d'heure fusionne ses événements sous une seule entrée, et le nom retenu
/// est celui du dernier événement compté (le plus récent).
fn bump(map: &mut HashMap<u64, RepoHourly>, id: u64, name: String, kind: EventKind) {
    // les événements non comptés ne doivent PAS créer d'entrée (sinon un
    // repo observé uniquement via CreateEvent ressemblerait à un repo actif)
    if matches!(kind, EventKind::Ignored | EventKind::Other) {
        return;
    }
    let e = map.entry(id).or_default();
    e.name = name;
    match kind {
        EventKind::Star => e.events.stars += 1,
        EventKind::Push { commits } => {
            e.events.pushes += 1;
            e.events.commits += commits;
        }
        EventKind::Fork => e.events.forks += 1,
        EventKind::PrOpened => e.events.prs += 1,
        EventKind::IssueOpened => e.events.issues += 1,
        EventKind::Release => e.events.releases += 1,
        EventKind::Ignored | EventKind::Other => unreachable!(),
    }
}

/// Agrège un ensemble de lignes d'événements.
pub fn aggregate_events<'a, I: IntoIterator<Item = &'a str>>(lines: I) -> HashMap<u64, RepoHourly> {
    let mut out: HashMap<u64, RepoHourly> = HashMap::new();
    for line in lines {
        let Some((id, name, kind)) = parse_event_line(line) else {
            continue;
        };
        bump(&mut out, id, name, kind);
    }
    out
}

/// Agrège un fichier horaire (contenu décompressé). Utilitaire de test ;
/// en production on utilise `aggregate_reader` (streaming).
pub fn aggregate_hour(content: &str) -> HashMap<u64, RepoHourly> {
    aggregate_events(content.lines())
}

/// Agrège un fichier horaire LU EN STREAMING : le contenu décompressé n'est
/// jamais matérialisé intégralement, seules les agrégats vivent en mémoire.
pub fn aggregate_reader(reader: impl BufRead) -> HashMap<u64, RepoHourly> {
    let lines = reader.lines();
    let mut out: HashMap<u64, RepoHourly> = HashMap::new();
    for line in lines {
        match line {
            Ok(line) => {
                if let Some((id, name, kind)) = parse_event_line(&line) {
                    bump(&mut out, id, name, kind);
                }
            }
            Err(e) => {
                // ligne UTF-8 illisible (données GH Archive corrompues) :
                // on saute la ligne en loggant
                tracing::warn!("ligne illisible ignorée: {e}");
            }
        }
    }
    out
}

/// URL d'une heure GH Archive. L'heure n'est PAS zéro-paddée (`…-30-0.json.gz`) :
/// `-00` … `-09` renvoient 404 et faisaient perdre 10 heures sur 24.
pub fn hour_url(year: i32, month: u32, day: u32, hour: u32) -> String {
    format!("https://data.gharchive.org/{year:04}-{month:02}-{day:02}-{hour}.json.gz")
}

/// Télécharge et agrège une heure donnée, en streaming.
/// `HourFetch::Unavailable` signale un 404 (heure pas encore archivée).
pub async fn fetch_hour(
    client: &reqwest::Client,
    year: i32,
    month: u32,
    day: u32,
    hour: u32,
) -> Result<HourFetch> {
    let url = hour_url(year, month, day, hour);
    let resp = client
        .get(&url)
        .send()
        .await
        .with_context(|| format!("GET {url}"))?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(HourFetch::Unavailable); // heure non archivée (trop récente)
    }
    let resp = resp
        .error_for_status()
        .with_context(|| format!("GET {url}"))?;
    // seule la version COMPRESSÉE (10-50 Mo) réside en mémoire ; le
    // décompressé (souvent >100 Mo) est consommé ligne par ligne
    let bytes = resp.bytes().await?;
    let gz = GzDecoder::new(&bytes[..]);
    Ok(HourFetch::Aggregated(aggregate_reader(BufReader::new(gz))))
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

    // Fixtures représentatives du format RÉEL GH Archive : `action` vit dans
    // `payload`, PushEvent porte `size` (nb de commits).

    const WATCH: &str = r#"{"type":"WatchEvent","actor":{"id":1,"login":"a"},"repo":{"id":10270250,"name":"torvalds/linux"},"payload":{"action":"started"}}"#;
    const PUSH3: &str = r#"{"type":"PushEvent","actor":{"id":2,"login":"b"},"repo":{"id":1,"name":"a/b"},"payload":{"push_id":10,"size":3,"distinct_size":2,"ref":"refs/heads/main","commits":[{"sha":"x"},{"sha":"y"},{"sha":"z"}]}}"#;
    const PUSH_NO_SIZE: &str = r#"{"type":"PushEvent","actor":{"id":2,"login":"b"},"repo":{"id":1,"name":"a/b"},"payload":{"push_id":11,"ref":"refs/heads/main","commits":[{"sha":"x"}]}}"#;
    const PR_OPENED: &str = r#"{"type":"PullRequestEvent","actor":{"id":3,"login":"c"},"repo":{"id":1,"name":"a/b"},"payload":{"action":"opened","number":7,"pull_request":{"merged":false}}}"#;
    const PR_CLOSED_MERGED: &str = r#"{"type":"PullRequestEvent","actor":{"id":3,"login":"c"},"repo":{"id":1,"name":"a/b"},"payload":{"action":"closed","number":7,"pull_request":{"merged":true}}}"#;
    const ISSUE_OPENED: &str = r#"{"type":"IssuesEvent","actor":{"id":4,"login":"d"},"repo":{"id":1,"name":"a/b"},"payload":{"action":"opened","number":8}}"#;
    const ISSUE_CLOSED: &str = r#"{"type":"IssuesEvent","actor":{"id":4,"login":"d"},"repo":{"id":1,"name":"a/b"},"payload":{"action":"closed","number":8}}"#;
    const RELEASE: &str = r#"{"type":"ReleaseEvent","actor":{"id":5,"login":"e"},"repo":{"id":1,"name":"a/b"},"payload":{"action":"published","release":{"tag_name":"v1.0"}}}"#;
    const FORK: &str = r#"{"type":"ForkEvent","actor":{"id":6,"login":"f"},"repo":{"id":1,"name":"a/b"},"payload":{"forkee":{"id":99}}}"#;
    const CREATE_EVENT: &str = r#"{"type":"CreateEvent","actor":{"id":7,"login":"g"},"repo":{"id":2,"name":"c/d"},"payload":{"ref":"main","ref_type":"branch"}}"#;
    // même repo (id 42) vu sous deux noms dans la MÊME heure (renommage) :
    // les événements doivent fusionner sous UNE entrée (clé = id GitHub)
    const RENAMED_OLD: &str = r#"{"type":"WatchEvent","actor":{"id":8,"login":"h"},"repo":{"id":42,"name":"old-owner/proj"},"payload":{"action":"started"}}"#;
    const RENAMED_NEW_PUSH: &str = r#"{"type":"PushEvent","actor":{"id":8,"login":"h"},"repo":{"id":42,"name":"new-owner/proj"},"payload":{"push_id":12,"size":2,"ref":"refs/heads/main","commits":[{"sha":"x"},{"sha":"y"}]}}"#;

    #[test]
    fn watch_est_une_star() {
        let (id, name, kind) = parse_event_line(WATCH).unwrap();
        assert_eq!((id, name.as_str()), (10270250, "torvalds/linux"));
        assert_eq!(kind, EventKind::Star);
    }

    #[test]
    fn push_compte_les_vrais_commits() {
        let (_, _, kind) = parse_event_line(PUSH3).unwrap();
        assert_eq!(
            kind,
            EventKind::Push { commits: 3 },
            "payload.size = 3 commits"
        );
        let (_, _, kind) = parse_event_line(PUSH_NO_SIZE).unwrap();
        assert_eq!(
            kind,
            EventKind::Push { commits: 1 },
            "sans size : fallback sur len(commits), sinon 1"
        );
    }

    #[test]
    fn pr_issue_ne_comptent_que_les_ouvertes() {
        assert_eq!(parse_event_line(PR_OPENED).unwrap().2, EventKind::PrOpened);
        assert_eq!(
            parse_event_line(PR_CLOSED_MERGED).unwrap().2,
            EventKind::Ignored,
            "PR fermée/merged : pas une nouvelle PR"
        );
        assert_eq!(
            parse_event_line(ISSUE_OPENED).unwrap().2,
            EventKind::IssueOpened
        );
        assert_eq!(
            parse_event_line(ISSUE_CLOSED).unwrap().2,
            EventKind::Ignored
        );
    }

    #[test]
    fn action_root_nest_pas_payload_action() {
        // Régression du bug initial : la racine n'a PAS d'action exploitable.
        // Événement réel : action dans payload. Avant le correctif, prs/issues
        // valaient TOUJOURS 0.
        let agg = aggregate_events([PR_OPENED, ISSUE_OPENED]);
        let e = &agg[&1].events;
        assert_eq!(e.prs, 1, "PR opened doit être comptée via payload.action");
        assert_eq!(
            e.issues, 1,
            "Issue opened doit être comptée via payload.action"
        );
    }

    #[test]
    fn agregat_complet_d_une_heure() {
        let content = [
            WATCH,
            PUSH3,
            PUSH_NO_SIZE,
            PR_OPENED,
            ISSUE_OPENED,
            RELEASE,
            FORK,
            CREATE_EVENT,
            PR_CLOSED_MERGED,
            ISSUE_CLOSED,
        ];
        let agg = aggregate_events(content);
        let e = &agg[&1].events;
        assert_eq!(e.stars, 0, "le star est sur torvalds/linux");
        assert_eq!(e.pushes, 2, "deux PushEvent");
        assert_eq!(e.commits, 4, "3 + 1 commits réels");
        assert_eq!(e.forks, 1);
        assert_eq!(e.prs, 1, "seule la PR opened compte");
        assert_eq!(e.issues, 1, "seule l'issue opened compte");
        assert_eq!(e.releases, 1);
        assert_eq!(e.total(), 6, "6 événements comptés");
        let linux = &agg[&10270250].events;
        assert_eq!(linux.stars, 1);
        assert!(!agg.contains_key(&2), "CreateEvent hors périmètre");
    }

    #[test]
    fn renommage_dans_l_heure_fusionne_par_id() {
        // régression : clé (id, name) produisait DEUX lignes pour le même
        // repo_events_hourly (repo_id, hour) → duplicate key au --repair
        let agg = aggregate_events([RENAMED_OLD, RENAMED_NEW_PUSH]);
        assert_eq!(agg.len(), 1, "un seul agrégat pour l'id 42");
        let e = &agg[&42];
        assert_eq!(e.events.stars, 1);
        assert_eq!(e.events.pushes, 1);
        assert_eq!(e.events.commits, 2);
        assert_eq!(e.name, "new-owner/proj", "le nom retenu est le plus récent");
    }

    #[test]
    fn streaming_equivalent_a_l_agregat_memoire() {
        // aggregate_reader (streaming) == aggregate_hour (mémoire)
        let content = [WATCH, PUSH3, PR_OPENED, ISSUE_OPENED, RELEASE, FORK].join("\n");
        let a = aggregate_hour(&content);
        let b = aggregate_reader(std::io::Cursor::new(content.as_bytes()));
        assert_eq!(a, b);
    }

    #[test]
    fn lignes_corrompues_sont_sautees() {
        let content = format!("{PUSH3}\n{{刑罚corrompu\n{WATCH}");
        let agg = aggregate_hour(&content);
        assert_eq!(agg.len(), 2, "les 2 lignes valides survivent");
    }

    #[test]
    fn hours_range() {
        let from = chrono::NaiveDate::from_ymd_opt(2026, 11, 23).unwrap();
        let to = chrono::NaiveDate::from_ymd_opt(2026, 11, 24).unwrap();
        assert_eq!(hours_between(from, to).len(), 48);
    }
}

#[cfg(test)]
mod url_tests {
    #[test]
    fn heure_sans_zero_initial() {
        assert_eq!(
            super::hour_url(2026, 11, 3, 7),
            "https://data.gharchive.org/2026-11-03-7.json.gz"
        );
        assert_eq!(
            super::hour_url(2026, 1, 30, 23),
            "https://data.gharchive.org/2026-01-30-23.json.gz"
        );
    }
}
