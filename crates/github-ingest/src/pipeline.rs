//! Pipeline : GH Archive → repos/events → scores → enrichissement API →
//! clustering/positionnement (gu-universe) → persistance PostgreSQL (positions
//! stables, nœuds d'octree, relations).

use crate::gharchive::{fetch_hour, hours_between, HourFetch, RepoHourly};
use crate::rest::{GitHubClient, SearchHitRaw};
use crate::{activity_score, growth_score};
use anyhow::{Context, Result};
use gu_data_model::{language_color, StarFlags};
use gu_spatial::{Octree, OctreeNode};
use gu_universe::{build_feature_space, layout_graph, RepoFeatures};
use sqlx::{PgPool, QueryBuilder, Row};
use std::collections::HashMap;

pub struct IngestStats {
    /// heures RÉELLEMENT importées cette exécution
    pub hours: usize,
    /// heures déjà `complete` lors d'un import précédent → non retéléchargées
    pub skipped: usize,
    /// heures indisponibles (404 : pas encore archivées) et en erreur réseau
    pub unavailable: usize,
    pub errors: usize,
    /// événements comptés des heures importées cette exécution
    pub events: u64,
    pub repos_touched: usize,
}

/// Statut d'une heure dans `ingest_hours`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HourStatus {
    /// agrégats persistés, complète — jamais retéléchargée sans force
    Complete,
    /// 404 : l'archive n'existe pas encore — retentée au prochain import
    Unavailable,
    /// échec réseau/décompression — retentée au prochain import
    Error,
}

/// Accès test au statut d'une heure (tests d'intégration idempotence).
/// Statut d'une heure GH Archive déjà en base (tests d'intégration).
#[cfg(feature = "integration")]
pub async fn hour_status_for_test(pool: &PgPool, hour: chrono::DateTime<chrono::Utc>) -> Option<HourStatus> {
    let row = sqlx::query("SELECT status FROM ingest_hours WHERE hour = $1")
        .bind(hour)
        .fetch_optional(pool)
        .await
        .expect("lecture ingest_hours");
    row.map(|r| match r.get::<String, _>("status").as_str() {
        "complete" => HourStatus::Complete,
        "unavailable" => HourStatus::Unavailable,
        "error" => HourStatus::Error,
        _ => HourStatus::Error,
    })
}

async fn hour_needs_import(
    pool: &PgPool,
    hour: chrono::DateTime<chrono::Utc>,
    repair: bool,
) -> Result<bool> {
    let row = sqlx::query("SELECT status, repaired FROM ingest_hours WHERE hour = $1")
        .bind(hour)
        .fetch_optional(pool)
        .await?;
    Ok(match row {
        None => true,
        Some(r) => {
            let status: String = r.get("status");
            let repaired: bool = r.try_get("repaired").unwrap_or(true);
            status != "complete" || (repair && !repaired)
        }
    })
}

async fn set_hour_status(
    tx: &mut sqlx::PgConnection,
    hour: chrono::DateTime<chrono::Utc>,
    status: HourStatus,
    repos: usize,
    events: i64,
) -> Result<()> {
    let label = match status {
        HourStatus::Complete => "complete",
        HourStatus::Unavailable => "unavailable",
        HourStatus::Error => "error",
    };
    sqlx::query(
        "INSERT INTO ingest_hours (hour, status, repos, events, imported_at, repaired)
         VALUES ($1, $2, $3, $4, now(), TRUE)
         ON CONFLICT (hour) DO UPDATE SET
           status = EXCLUDED.status, repos = EXCLUDED.repos,
           events = EXCLUDED.events, imported_at = now(), repaired = TRUE",
    )
    .bind(hour)
    .bind(label)
    .bind(repos as i32)
    .bind(events as i64)
    .execute(&mut *tx)
    .await?;
    Ok(())
}

/// Taille des batchs d'insertion (repos et événements).
const BATCH: usize = 500;

/// Ingère les heures GH Archive entre deux dates (UTC, inclus).
///
/// IDEMPOTENT : une heure au statut `complete` est sautée ; réimporter une
/// heure non complête REMPLACE ses agrégats (jamais d'addition). Réexécuter
/// un import identique ne change donc JAMAIS les totaux.
pub async fn run_gharchive(pool: &PgPool, from: chrono::NaiveDate, to: chrono::NaiveDate) -> Result<IngestStats> {
    run_gharchive_with_repair(pool, from, to, false).await
}

pub async fn run_gharchive_with_repair(
    pool: &PgPool,
    from: chrono::NaiveDate,
    to: chrono::NaiveDate,
    repair: bool,
) -> Result<IngestStats> {
    let client = reqwest::Client::builder().timeout(std::time::Duration::from_secs(120)).build()?;
    let mut stats = IngestStats { hours: 0, skipped: 0, unavailable: 0, errors: 0, events: 0, repos_touched: 0 };
    for (y, m, d, h) in hours_between(from, to) {
        let date = chrono::NaiveDate::from_ymd_opt(y, m, d).context("date invalide")?;
        let naive = date.and_hms_opt(h, 0, 0).context("heure invalide")?;
        let hour = chrono::DateTime::<chrono::Utc>::from_naive_utc_and_offset(naive, chrono::Utc);

        // heure déjà importée complètement (et réparée si --repair) → ne rien retélécharger
        if !hour_needs_import(pool, hour, repair).await? {
            stats.skipped += 1;
            continue;
        }

        match fetch_hour(&client, y, m, d, h).await {
            Ok(HourFetch::Unavailable) => {
                stats.unavailable += 1;
                let mut tx = pool.begin().await?;
                set_hour_status(&mut tx, hour, HourStatus::Unavailable, 0, 0).await?;
                tx.commit().await?;
                tracing::debug!("heure {y}-{m}-{d} {h}h : pas encore archivée");
            }
            Ok(HourFetch::Aggregated(agg)) => {
                let events: i64 = agg.values().map(|r| r.events.total()).sum();
                let repos = agg.len();
                stats.hours += 1;
                stats.events += events as u64;
                stats.repos_touched += repos;
                persist_hour(pool, hour, &agg).await?;
                tracing::info!(
                    "heure {y:04}-{m:02}-{d:02}T{h:02}:00Z : {repos} repos, {events} événements comptés"
                );
                // une heure sans événement compté est néanmoins COMPLETE :
                // ne pas la retélécharger indéfiniment
            }
            Err(e) => {
                stats.errors += 1;
                tracing::warn!("heure {y}-{m}-{d} {h}h en erreur (retentée au prochain import): {e:#}");
                // trace l'échec pour le diagnostic MAIS ne bloque pas la suite
                if let Ok(mut tx) = pool.begin().await {
                    if set_hour_status(&mut tx, hour, HourStatus::Error, 0, 0).await.is_ok() {
                        let _ = tx.commit().await;
                    }
                }
            }
        }
    }
    run_score(pool).await?;
    Ok(stats)
}

/// Persiste les agrégats d'une heure de manière IDEMPOTENTE :
/// dans UNE transaction —
///   1. purge les agrégats précédents de cette heure (imports partiels/antérieurs) ;
///   2. insère les nouveaux agrégats en batch ;
///   3. upsert les repos en batch (les renommages mettent à jour
///      name_with_owner/owner/name/html_url) ;
///   4. marque l'heure `complete`.
/// Réimporter la même heure donne donc exactement les mêmes totaux.
pub async fn persist_hour(
    pool: &PgPool,
    hour: chrono::DateTime<chrono::Utc>,
    agg: &HashMap<u64, RepoHourly>,
) -> Result<()> {
    let mut tx = pool.begin().await?;

    // 1. remplacement : les agrégats de cette heure (import incomplet d'une
    //    exécution précédente interrompue) sont purgés — JAMAIS additionnés
    sqlx::query("DELETE FROM repo_events_hourly WHERE hour = $1")
        .bind(hour)
        .execute(&mut *tx)
        .await?;

    // 2. upsert des repos en batch — les renommages GitHub propagent
    //    name_with_owner, owner, name et l'URL
    let entries: Vec<(&u64, &String, &crate::gharchive::HourlyEvents)> = agg.iter().map(|(id, r)| (id, &r.name, &r.events)).collect();
    for chunk in entries.chunks(BATCH) {
        if chunk.is_empty() {
            continue;
        }
        let mut qb = QueryBuilder::new(
            "INSERT INTO repos (id, name_with_owner, owner, name, html_url, fetched_at) VALUES ",
        );
        for (i, (id, name, _)) in chunk.iter().enumerate() {
            let (owner, repo) = name.split_once('/').unwrap_or((name.as_str(), ""));
            if i > 0 {
                qb.push(", ");
            }
            qb.push("(");
            qb.push_bind(**id as i64);
            qb.push(", ");
            qb.push_bind(name.as_str());
            qb.push(", ");
            qb.push_bind(owner);
            qb.push(", ");
            qb.push_bind(repo);
            qb.push(", ");
            qb.push_bind(format!("https://github.com/{name}"));
            qb.push(", now())");
        }
        qb.push(" ON CONFLICT (id) DO UPDATE SET name_with_owner = EXCLUDED.name_with_owner, owner = EXCLUDED.owner, name = EXCLUDED.name, html_url = EXCLUDED.html_url, fetched_at = now()");
        qb.build()
            .execute(&mut *tx)
            .await?;
    }

    // 3. agrégats horaires en batch (lignes purgées à l'étape 1 : insert sec)
    for chunk in entries.chunks(BATCH) {
        if chunk.is_empty() {
            continue;
        }
        let mut qb = QueryBuilder::new(
            "INSERT INTO repo_events_hourly (repo_id, hour, stars, pushes, commits, forks, prs, issues, releases) VALUES ",
        );
        for (i, (id, _, e)) in chunk.iter().enumerate() {
            if i > 0 {
                qb.push(", ");
            }
            qb.push("(");
            qb.push_bind(**id as i64);
            qb.push(", ");
            qb.push_bind(hour);
            for v in [e.stars, e.pushes, e.commits, e.forks, e.prs, e.issues, e.releases] {
                qb.push(", ");
                qb.push_bind(v as i32);
            }
            qb.push(")");
        }
        qb.build()
            .execute(&mut *tx)
            .await?;
    }

    // 4. l'heure est complète
    let events: i64 = agg.values().map(|r| r.events.total()).sum();
    set_hour_status(&mut tx, hour, HourStatus::Complete, agg.len(), events).await?;

    tx.commit().await?;
    Ok(())
}

/// Recalcule les scores d'activité / croissance à partir des événements horaires.
///
/// Les fenêtres (24 h / 7 j / 30 j) sont ancrées sur la DERNIÈRE HEURE ARCHIVÉE
/// (`max(hour)` de ingest_hours complete) et non sur `now()` : GH Archive a
/// ~24 h de retard, `now() - 24 h` serait toujours après la dernière heure
/// importée et tous les scores seraient à zéro à tort.
pub async fn run_score(pool: &PgPool) -> Result<u64> {
    let last_hour: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar("SELECT max(hour) FROM ingest_hours WHERE status = 'complete'")
            .fetch_one(pool)
            .await?;
    let Some(last_hour) = last_hour else {
        return Ok(0); // aucune heure archivée : rien à scorer
    };
    let res = sqlx::query(
        r#"UPDATE repos r SET
             stars_gained_24h = COALESCE((SELECT SUM(e.stars) FROM repo_events_hourly e WHERE e.repo_id = r.id AND e.hour > $1 - interval '24 hours'), 0),
             stars_gained_7d  = COALESCE((SELECT SUM(e.stars) FROM repo_events_hourly e WHERE e.repo_id = r.id AND e.hour > $1 - interval '7 days'), 0),
             stars_gained_30d = COALESCE((SELECT SUM(e.stars) FROM repo_events_hourly e WHERE e.repo_id = r.id AND e.hour > $1 - interval '30 days'), 0),
             pushes_24h      = COALESCE((SELECT SUM(e.pushes) FROM repo_events_hourly e WHERE e.repo_id = r.id AND e.hour > $1 - interval '24 hours'), 0),
             activity_score  = LEAST(
                 LN(GREATEST(COALESCE((SELECT SUM(e.stars + e.pushes + e.commits + e.forks + e.prs + e.issues + e.releases) FROM repo_events_hourly e WHERE e.repo_id = r.id AND e.hour > $1 - interval '24 hours'), 0)
                    + 3 * GREATEST(COALESCE((SELECT SUM(e.stars) FROM repo_events_hourly e WHERE e.repo_id = r.id AND e.hour > $1 - interval '24 hours'), 0), 0), 1)) / 9.0,
                 1.0)
           WHERE EXISTS (SELECT 1 FROM repo_events_hourly e WHERE e.repo_id = r.id)"#,
    )
    .bind(last_hour)
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}

/// Enrichissement PROGRESSIF ET DIVERSIFIÉ via l'API search GitHub.
///
/// L'ancienne version ne ciblait que les repos les plus étoilés (biais
/// signalé par l'audit) : le layout ne voyait que la tête de la popularité.
/// Cette version visite des strates de stars (1-49 → 20k+), entrelace tri
/// « popularité » et tri « activité récente », et décline par langages
/// dominants OBSERVÉS dans la base — visant différentes communautés,
/// tailles, langages et niveaux d'activité. Chaque run est borné par des
/// budgets explicites (appels search, appels core README) : reproductible,
/// annulable, reprenable — réexécuter la commande poursuit la couverture.
pub struct EnrichOptions {
    /// Nouveaux repos à enrichir ce run (0 = sans limite, jusqu'aux budgets).
    pub target: usize,
    /// Budget maximal d'appels API search ce run (1 appel = ≤ 100 repos).
    pub max_search_calls: usize,
    /// Budget maximal d'appels API core pour les README ce run.
    pub readme_budget: usize,
    /// Ne cibler que les repos poussés ces N derniers jours (0 : pas de filtre).
    pub updated_within_days: u32,
}

/// Rapport d'un run d'enrichissement — affiché, testable, sans invention.
#[derive(Debug, Default, PartialEq)]
pub struct EnrichReport {
    /// repos retournés par l'API et persistés
    pub queried: usize,
    /// repos enrichis pour la première fois
    pub new_repos: usize,
    /// repos déjà enrichis rencontrés (métadonnées rafraîchies)
    pub already_enriched: usize,
    pub search_calls: usize,
    pub readme_fetched: usize,
    pub errors: usize,
    /// nouveaux repos par étiquette de strate (déterministe)
    pub by_bucket: Vec<(String, usize)>,
}

/// Une requête de la file d'enrichissement.
pub struct QuerySlot {
    /// étiquette de strate (rapport)
    pub label: String,
    /// query GitHub search (encodée)
    pub query: String,
    /// tri ("stars" ou "updated")
    pub sort: &'static str,
}

/// Strates de stars couvrant l'ENTIÈRE la population (du 1★ au 20k+★) :
/// la diversité de tailles prime sur le simple head populaire.
const STAR_BUCKETS: &[(&str, &str)] = &[
    ("stars:1..49", "1-49"),
    ("stars:50..199", "50-199"),
    ("stars:200..999", "200-999"),
    ("stars:1000..4999", "1k-5k"),
    ("stars:5000..19999", "5k-20k"),
    ("stars:%3E%3D20000", "20k+"),
];

/// Encode un token de qualifier search (`C++` → `C%2B%2B`, `Objective C` →
/// `Objective+C`) : l'API URL-dupe le `+` en espace et casse les langages
/// à caractères spéciaux.
fn encode_qualifier_token(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '+' => out.push_str("%2B"),
            '#' => out.push_str("%23"),
            ' ' => out.push('+'),
            c => out.push(c),
        }
    }
    out
}

/// File de requêtes : d'abord chaque strate en tri popularité PUIS en tri
/// activité récente (toutes les tailles sont visitées dès les premiers
/// appels), ensuite la déclinaison par langages dominants. Ordre fixe,
/// donc reproductible et reprenable.
fn build_search_queue(langs: &[String], updated_days: u32) -> Vec<QuerySlot> {
    let mut out: Vec<QuerySlot> = Vec::new();
    for (bucket, label) in STAR_BUCKETS {
        out.push(QuerySlot { label: (*label).into(), query: (*bucket).into(), sort: "stars" });
    }
    let pushed = (updated_days > 0).then(|| {
        let d = (chrono::Utc::now() - chrono::Duration::days(updated_days as i64)).date_naive();
        format!("pushed:%3E{d}")
    });
    for (bucket, label) in STAR_BUCKETS {
        let q = match &pushed {
            Some(p) => format!("{bucket}+{p}"),
            None => (*bucket).into(),
        };
        out.push(QuerySlot { label: format!("{label}/récent"), query: q, sort: "updated" });
    }
    for l in langs {
        let enc = encode_qualifier_token(&l.to_lowercase());
        for (bucket, label) in STAR_BUCKETS {
            out.push(QuerySlot {
                label: format!("{label}/{l}"),
                query: format!("{bucket}+language:{enc}"),
                sort: "stars",
            });
        }
    }
    out
}

pub async fn run_enrich(pool: &PgPool, opts: &EnrichOptions, token: Option<String>) -> Result<EnrichReport> {
    let mut client = GitHubClient::new(token)?;
    let mut report = EnrichReport::default();
    let mut by_bucket: HashMap<String, usize> = HashMap::new();

    // langages dominants OBSERVÉS : la déclinaison suit les communautés réelles
    let langs: Vec<String> =
        sqlx::query_scalar("SELECT language FROM repos WHERE language IS NOT NULL GROUP BY language ORDER BY COUNT(*) DESC LIMIT 10")
            .fetch_all(pool)
            .await?;
    let queue = build_search_queue(&langs, opts.updated_within_days);
    tracing::info!("enrich: {} requêtes planifiées (langues: {:?})", queue.len(), langs);

    'queries: for slot in &queue {
        if report.search_calls >= opts.max_search_calls {
            break;
        }
        if opts.target > 0 && report.new_repos >= opts.target {
            break;
        }
        let mut page = 1u32;
        let mut seen = 0usize;
        loop {
            if report.search_calls >= opts.max_search_calls || (opts.target > 0 && report.new_repos >= opts.target) {
                break 'queries;
            }
            if page > 10 {
                break; // limite API search : 1000 résultats par requête
            }
            let res = match client.search_repositories(&slot.query, slot.sort, "desc", 100, page).await {
                Ok(r) => r,
                Err(e) => {
                    report.errors += 1;
                    let msg = format!("{e:#}");
                    tracing::warn!("query {:?} échouée: {msg}", slot.query);
                    // limite persistante : insister sur d'autres slots ne fait
                    // qu'aggraver le cooldown de l'IP — on ABORTE le run et on
                    // reprendra plus tard (les repos déjà persistés le restent).
                    // Toute erreur rate-limit qui REMONTE est persistante : les
                    // 403/429 transitoires sont retryés dans search_repositories.
                    if msg.contains("rate limit") {
                        tracing::warn!("abandon du run d'enrichissement : reprendre plus tard ou avec un jeton GITHUB_TOKEN");
                        report.by_bucket = final_buckets(&mut by_bucket);
                        run_score(pool).await?;
                        return Ok(report);
                    }
                    break;
                }
            };
            report.search_calls += 1;
            if res.items.is_empty() {
                break;
            }
            seen += res.items.len();
            // déjà enrichis ? (batch : 1 requête SQL par page)
            let ids: Vec<i64> = res.items.iter().map(|h| h.id as i64).collect();
            let existing: std::collections::HashSet<i64> =
                sqlx::query_scalar("SELECT id FROM repos WHERE id = ANY($1) AND enriched")
                    .bind(&ids)
                    .fetch_all(pool)
                    .await?
                    .into_iter()
                    .collect();
            for hit in &res.items {
                let fresh = !existing.contains(&(hit.id as i64));
                upsert_search_hit(pool, hit).await?;
                // snapshot des compteurs réels : base de la croissance NETTE
                // (signée, potentiellement négative) entre deux observations
                sqlx::query(
                    "INSERT INTO repo_snapshots (repo_id, observed_at, stars, forks, open_issues)
                     VALUES ($1, date_trunc('hour', now()), $2, $3, $4)
                     ON CONFLICT (repo_id, observed_at) DO UPDATE SET
                       stars = EXCLUDED.stars, forks = EXCLUDED.forks, open_issues = EXCLUDED.open_issues",
                )
                .bind(hit.id as i64)
                .bind(hit.stars as i32)
                .bind(hit.forks as i32)
                .bind(hit.open_issues as i32)
                .execute(pool)
                .await?;
                report.queried += 1;
                if fresh {
                    report.new_repos += 1;
                    *by_bucket.entry(slot.label.clone()).or_insert(0) += 1;
                } else {
                    report.already_enriched += 1;
                }
            }
            if res.items.len() < 100 || seen >= res.total_count as usize {
                break;
            }
            page += 1;
        }
    }

    // README — budget core explicite : priorité aux repos SANS description
    // (sans eux les features TF-IDF seraient vides), puis les plus populaires
    if opts.readme_budget > 0 {
        let rows: Vec<(i64, String)> = sqlx::query_as(
            "SELECT id, name_with_owner FROM repos
             WHERE enriched AND stars > 0 AND (readme_excerpt IS NULL OR readme_excerpt = '')
             ORDER BY (description IS NULL) DESC, stars DESC LIMIT $1",
        )
        .bind(opts.readme_budget as i64)
        .fetch_all(pool)
        .await?;
        tracing::info!("enrich: {} README à essayer (budget {})", rows.len(), opts.readme_budget);
        for (id, name) in rows {
            match client.fetch_readme_excerpt(&name, 4000).await {
                Some(excerpt) => {
                    sqlx::query("UPDATE repos SET readme_excerpt = $2 WHERE id = $1")
                        .bind(id)
                        .bind(&excerpt)
                        .execute(pool)
                        .await?;
                    report.readme_fetched += 1;
                }
                None => {}
            }
        }
    }

    // table des langages rencontrés
    let langs: Vec<(String,)> = sqlx::query_as("SELECT DISTINCT language FROM repos WHERE language IS NOT NULL")
        .fetch_all(pool)
        .await?;
    for (name,) in langs {
        let id = lang_id(&name);
        let c = language_color(&name);
        let hex = format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2]);
        sqlx::query("INSERT INTO languages (id, name, color) VALUES ($1,$2,$3) ON CONFLICT (id) DO UPDATE SET color = EXCLUDED.color")
            .bind(id)
            .bind(&name)
            .bind(hex)
            .execute(pool)
            .await?;
    }
    sqlx::query("UPDATE repos r SET language_id = l.id FROM languages l WHERE r.language = l.name AND r.language_id IS NULL")
        .execute(pool)
        .await?;

    let mut buckets: Vec<(String, usize)> = by_bucket.into_iter().collect();
    buckets.sort_by(|a, b| a.0.cmp(&b.0));
    report.by_bucket = buckets;
    run_score(pool).await?;
    Ok(report)
}

/// Finalise le compte par strate depuis la map en cours (abort anticipé).
fn final_buckets(by_bucket: &mut HashMap<String, usize>) -> Vec<(String, usize)> {
    let mut buckets: Vec<(String, usize)> = std::mem::take(by_bucket).into_iter().collect();
    buckets.sort_by(|a, b| a.0.cmp(&b.0));
    buckets
}

/// Upsert direct depuis un item de l'API search (métadonnées réelles, sans appel core).
pub async fn upsert_search_hit(pool: &PgPool, h: &SearchHitRaw) -> Result<()> {
    let topics = serde_json::to_value(&h.topics)?;
    let parse_ts = |s: &Option<String>| -> Option<chrono::DateTime<chrono::Utc>> {
        s.as_deref().and_then(|x| chrono::DateTime::parse_from_rfc3339(x).ok()).map(|d| d.with_timezone(&chrono::Utc))
    };
    let (owner, name) = h.full_name.split_once('/').unwrap_or((h.full_name.as_str(), ""));
    sqlx::query(
        r#"INSERT INTO repos (id, name_with_owner, owner, name, description, language, topics, stars, forks,
                             open_issues, watchers, created_at, last_push_at, gh_updated_at, homepage,
                             license, html_url, owner_avatar, enriched, fetched_at)
           VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18, TRUE, now())
           ON CONFLICT (id) DO UPDATE SET
             name_with_owner = EXCLUDED.name_with_owner, description = EXCLUDED.description,
             language = EXCLUDED.language, topics = EXCLUDED.topics, stars = EXCLUDED.stars,
             forks = EXCLUDED.forks, open_issues = EXCLUDED.open_issues, watchers = EXCLUDED.watchers,
             created_at = EXCLUDED.created_at, last_push_at = EXCLUDED.last_push_at,
             gh_updated_at = EXCLUDED.gh_updated_at, homepage = EXCLUDED.homepage, license = EXCLUDED.license,
             html_url = EXCLUDED.html_url, owner_avatar = EXCLUDED.owner_avatar, enriched = TRUE, fetched_at = now()"#,
    )
    .bind(h.id as i64)
    .bind(&h.full_name)
    .bind(owner)
    .bind(name)
    .bind(&h.description)
    .bind(&h.language)
    .bind(&topics)
    .bind(h.stars as i64)
    .bind(h.forks as i32)
    .bind(h.open_issues as i32)
    .bind(h.watchers as i32)
    .bind(parse_ts(&h.created_at))
    .bind(parse_ts(&h.pushed_at))
    .bind(parse_ts(&h.pushed_at))
    .bind(&h.homepage)
    .bind(&h.license)
    .bind(&h.url)
    .bind(&h.owner_avatar)
    .execute(pool)
    .await?;
    Ok(())
}

/// id de langage stable (hash déterministe du nom en minuscules).
pub fn lang_id(name: &str) -> i32 {
    gu_data_model::language_id(name) as i32
}

async fn upsert_repo_meta(pool: &PgPool, m: &crate::rest::RepoMeta, readme: Option<String>) -> Result<()> {
    let topics = serde_json::to_value(&m.topics)?;
    let c = m.language.as_deref().map(language_color).unwrap_or([0x8a, 0x8f, 0x98]);
    let _ = c;
    sqlx::query(
        r#"INSERT INTO repos (id, name_with_owner, owner, name, description, language, topics, stars, forks,
                               open_issues, watchers, size_kb, created_at, last_push_at, gh_updated_at, homepage,
                               license, html_url, owner_avatar, readme_excerpt, enriched, fetched_at)
           VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20, TRUE, now())
           ON CONFLICT (id) DO UPDATE SET
             name_with_owner = EXCLUDED.name_with_owner, description = EXCLUDED.description,
             language = EXCLUDED.language, topics = EXCLUDED.topics, stars = EXCLUDED.stars,
             forks = EXCLUDED.forks, open_issues = EXCLUDED.open_issues, watchers = EXCLUDED.watchers,
             size_kb = EXCLUDED.size_kb, created_at = EXCLUDED.created_at, last_push_at = EXCLUDED.last_push_at,
             gh_updated_at = EXCLUDED.gh_updated_at, homepage = EXCLUDED.homepage, license = EXCLUDED.license,
             html_url = EXCLUDED.html_url, owner_avatar = EXCLUDED.owner_avatar,
             readme_excerpt = COALESCE(EXCLUDED.readme_excerpt, repos.readme_excerpt),
             enriched = TRUE, fetched_at = now()"#,
    )
    .bind(m.id as i64)
    .bind(&m.full_name)
    .bind(&m.owner_login)
    .bind(&m.name)
    .bind(&m.description)
    .bind(&m.language)
    .bind(&topics)
    .bind(m.stars as i64)
    .bind(m.forks as i32)
    .bind(m.open_issues as i32)
    .bind(m.watchers as i32)
    .bind(m.size_kb as i32)
    .bind(m.created_at.as_deref().and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok()).map(|d| d.with_timezone(&chrono::Utc)))
    .bind(m.pushed_at.as_deref().and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok()).map(|d| d.with_timezone(&chrono::Utc)))
    .bind(m.updated_at.as_deref().and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok()).map(|d| d.with_timezone(&chrono::Utc)))
    .bind(&m.homepage)
    .bind(&m.license)
    .bind(&m.html_url)
    .bind(&m.owner_avatar)
    .bind(&readme)
    .execute(pool)
    .await?;
    // relation fork_of si le repo est un fork
    if m.is_fork {
        if let Some(parent) = &m.parent_full_name {
            if let Some(parent_id) = lookup_id_by_name(pool, parent).await? {
                sqlx::query("INSERT INTO relations (a, b, kind, weight) VALUES ($1,$2,'fork_of',1.0) ON CONFLICT (a,b) DO NOTHING")
                    .bind(m.id as i64)
                    .bind(parent_id as i64)
                    .execute(pool)
                    .await?;
            }
        }
    }
    Ok(())
}

pub async fn lookup_id_by_name(pool: &PgPool, name: &str) -> Result<Option<u64>> {
    let rows = sqlx::query("SELECT id FROM repos WHERE name_with_owner = $1 ORDER BY fetched_at DESC LIMIT 1")
        .bind(name)
        .fetch_all(pool)
        .await?;
    Ok(rows.first().map(|r| r.get::<i64, _>(0) as u64))
}

pub struct LayoutStats {
    pub repos: usize,
    pub communities: usize,
    pub clusters: usize,
    pub nodes: usize,
    pub relations: usize,
}

/// Construit l'univers (clustering + positions) et persiste le tout.
pub async fn run_layout(pool: &PgPool) -> Result<LayoutStats> {
    #[derive(sqlx::FromRow)]
    struct Row_ {
        id: i64,
        name_with_owner: String,
        description: Option<String>,
        readme_excerpt: Option<String>,
        language: Option<String>,
        topics: serde_json::Value,
        stars: i32,
        forks: i32,
        open_issues: i32,
        activity_score: Option<f64>,
        stars_gained_24h: Option<i32>,
        stars_gained_7d: Option<i32>,
        stars_gained_30d: Option<i32>,
        pushes_24h: Option<i32>,
    }
    let rows = sqlx::query_as::<_, Row_>(
        r#"SELECT id, name_with_owner, description, readme_excerpt, language, topics, stars, forks, open_issues,
                  activity_score, stars_gained_24h, stars_gained_7d, stars_gained_30d, pushes_24h
           FROM repos WHERE stars > 0 ORDER BY stars DESC"#,
    )
    .fetch_all(pool)
    .await?;
    let mut features: Vec<RepoFeatures> = Vec::with_capacity(rows.len());
    for r in &rows {
        let topics: Vec<String> = serde_json::from_value(r.topics.clone()).unwrap_or_default();
        let text = gu_universe::compose_text(
            r.description.as_deref().unwrap_or(""),
            r.readme_excerpt.as_deref(),
            &topics,
        );
        let events_24h = (r.pushes_24h.unwrap_or(0) as i64 + r.stars_gained_24h.unwrap_or(0) as i64) as u64;
        features.push(RepoFeatures {
            id: r.id as u64,
            name: r.name_with_owner.clone(),
            text,
            language: r.language.clone(),
            stars: r.stars as u64,
            forks: r.forks as u32,
            open_issues: r.open_issues as u32,
            activity: activity_score(events_24h, r.stars_gained_24h.unwrap_or(0) as i64),
            growth: growth_score(r.stars as u64, r.stars_gained_7d.unwrap_or(0) as i64),
            events_24h,
            stars_gained_24h: r.stars_gained_24h.unwrap_or(0) as i64,
            stars_gained_7d: r.stars_gained_7d.unwrap_or(0) as i64,
        });
    }
    tracing::info!("layout sur {} repos", features.len());
    // features + graphe kNN UNE SEULE FOIS : le même graphe sert aux
    // communautés (layout) ET aux relations de similarité (persistance)
    // — l'ancien pipeline reconstruisait le TF-IDF et recalculait le kNN
    // quadratique une seconde fois sur les mêmes données.
    let space = build_feature_space(&features);
    let graph = space.index.knn_graph(8, 0.08);
    let mut out = layout_graph(&features, &space, &graph);

    // Préserve la structure spatiale existante SANS la désynchroniser des
    // centres de galaxies recalculés : les positions ABSOLUES des étoiles ne
    // peuvent pas être conservées telles quelles alors que `layout_graph`
    // recalcule les centres (centers sémantiques) — le voile de la galaxie
    // serait détaché de ses étoiles. On conserve donc :
    //   - un repo déjà positionné qui RESTE dans la MÊME communauté : sa
    //     position relative au centre, translatée vers le nouveau centre
    //     (translation rigide : la structure interne de la galaxie ne bouge
    //     pas, seule la galaxie entière glisse dans l'univers) ;
    //   - un repo qui CHANGE de communauté (ou dont la communauté disparaît) :
    //     sa position FRAÎCHEMENT calculée par le layout (repositionnement
    //     légitime) ;
    //   - un nouveau repo (pos IS NULL) : sa position calculée.
    let old_comm_centers: HashMap<i32, [f64; 3]> = sqlx::query("SELECT id, center FROM communities")
        .fetch_all(pool)
        .await?
        .iter()
        .filter_map(|r| {
            let id: i32 = r.get("id");
            let c: Vec<f64> = r.try_get("center").ok()?;
            (c.len() == 3).then_some((id, [c[0], c[1], c[2]]))
        })
        .collect();
    let old_repo: HashMap<u64, (i32, [f64; 3])> =
        sqlx::query("SELECT id, community_id, pos FROM repos WHERE pos IS NOT NULL")
            .fetch_all(pool)
            .await?
            .iter()
            .filter_map(|r| {
                let id: i64 = r.get("id");
                let comm: i32 = r.get("community_id");
                let p: Vec<f64> = r.try_get("pos").ok()?;
                (p.len() == 3).then_some((id as u64, (comm, [p[0], p[1], p[2]])))
            })
            .collect();
    let new_centers: HashMap<i32, [f64; 3]> = out
        .galaxies
        .iter()
        .map(|g| (g.id as i32, g.centroid))
        .collect();
    let mut preserved = 0usize;
    for s in &mut out.stars {
        if let Some((old_comm, old_pos)) = old_repo.get(&s.id) {
            // même communauté, ancien centre et nouveau centre connus :
            // translation rigide vers le nouveau centre
            if *old_comm == s.community as i32 {
                if let (Some(oc), Some(nc)) =
                    (old_comm_centers.get(old_comm), new_centers.get(old_comm))
                {
                    s.pos = [
                        old_pos[0] + (nc[0] - oc[0]),
                        old_pos[1] + (nc[1] - oc[1]),
                        old_pos[2] + (nc[2] - oc[2]),
                    ];
                    preserved += 1;
                }
            }
            // sinon : la position fraîchement calculée par le layout reste
        }
    }

    // ---- persistance non destructive ----
    let mut tx = pool.begin().await?;
    // Nettoie uniquement les anciens nœuds d'octree (index dérivé) et les
    // anciennes relations `similar` — JAMAIS `TRUNCATE`, afin de préserver
    // les relations factuelles (`fork_of`) et les identités persistantes.
    sqlx::query("DELETE FROM nodes").execute(&mut *tx).await?;
    sqlx::query("DELETE FROM relations WHERE kind = 'similar'").execute(&mut *tx).await?;
    // Les clusters des communautés qui vont disparaître (id >= N) sont
    // supprimés AVANT les communautés : sinon la FK clusters_community_id
    // bloque le DELETE quand le nouveau layout a moins de galaxies.
    sqlx::query("DELETE FROM clusters WHERE community_id >= $1").bind(out.galaxies.len() as i32).execute(&mut *tx).await?;
    sqlx::query("DELETE FROM clusters WHERE id >= $1").bind(out.clusters.len() as i32).execute(&mut *tx).await?;
    sqlx::query("DELETE FROM communities WHERE id >= $1").bind(out.galaxies.len() as i32).execute(&mut *tx).await?;
    // galaxies
    for g in &out.galaxies {
        let hex = format!("#{:02x}{:02x}{:02x}", g.color[0], g.color[1], g.color[2]);
        let shape = format!("{:?}", g.shape).to_lowercase();
        sqlx::query(
            "INSERT INTO communities (id, name, keywords, color, center, radius, shape, repo_count, basis_u, basis_v, basis_n)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)
             ON CONFLICT (id) DO UPDATE SET name=EXCLUDED.name, keywords=EXCLUDED.keywords, color=EXCLUDED.color, center=EXCLUDED.center,
               radius=EXCLUDED.radius, shape=EXCLUDED.shape, repo_count=EXCLUDED.repo_count,
               basis_u=EXCLUDED.basis_u, basis_v=EXCLUDED.basis_v, basis_n=EXCLUDED.basis_n",
        )
        .bind(g.id as i32)
        .bind(&g.label)
        .bind(&g.keywords)
        .bind(hex)
        .bind(&g.centroid)
        .bind(g.radius)
        .bind(shape)
        .bind(g.count as i32)
        .bind(&g.basis[0])
        .bind(&g.basis[1])
        .bind(&g.basis[2])
        .execute(&mut *tx)
        .await?;
    }
    // clusters
    for c in &out.clusters {
        sqlx::query(
            "INSERT INTO clusters (id, community_id, label, centroid, radius, repo_count) VALUES ($1,$2,$3,$4,$5,$6)
             ON CONFLICT (id) DO UPDATE SET label=EXCLUDED.label, centroid=EXCLUDED.centroid, radius=EXCLUDED.radius, repo_count=EXCLUDED.repo_count",
        )
        .bind(c.id as i32)
        .bind(c.galaxy as i32)
        .bind(&c.label)
        .bind(&c.centroid)
        .bind(c.radius)
        .bind(c.count as i32)
        .execute(&mut *tx)
        .await?;
    }
    // repos : positions + classification + flags + taille (stables, keyed par id)
    for s in &out.stars {
        let flags = s.visual.flags.bits() as i16;
        sqlx::query(
            "UPDATE repos SET pos = $2, community_id = $3, cluster_id = $4, size_log = $5, flags = $6 WHERE id = $1",
        )
        .bind(s.id as i64)
        .bind(&s.pos)
        .bind(s.community as i32)
        .bind(s.cluster as i32)
        .bind(s.visual.size)
        .bind(flags)
        .execute(&mut *tx)
        .await?;
    }
    // nœuds de l'octree (positions f64) pour le streaming
    let points: Vec<(u64, [f64; 3])> = out.stars.iter().map(|s| (s.id, s.pos)).collect();
    let colors: Vec<[u8; 3]> = out.stars.iter().map(|s| [s.visual.color[0], s.visual.color[1], s.visual.color[2]]).collect();
    let octree = Octree::build(&points, 12, 32);
    let mut nodes = Vec::new();
    collect_nodes(&octree.root, &mut nodes);
    for n in &nodes {
        sqlx::query(
            "INSERT INTO nodes (code, depth, anchor, half_size, count, centroid, color, activity) VALUES ($1,$2,$3,$4,$5,$6,$7,$8)
             ON CONFLICT (depth, code) DO UPDATE SET count=EXCLUDED.count, centroid=EXCLUDED.centroid, color=EXCLUDED.color, activity=EXCLUDED.activity",
        )
        .bind(n.code.code as i64)
        .bind(n.code.depth as i16)
        .bind(&n.code.center())
        .bind(n.code.half_size())
        .bind(n.count as i32)
        .bind(&[n.centroid.x, n.centroid.y, n.centroid.z])
        .bind({
            let c = node_color(n, &colors);
            u32::from_le_bytes([
                c[0].clamp(0.0, 255.0) as u8,
                c[1].clamp(0.0, 255.0) as u8,
                c[2].clamp(0.0, 255.0) as u8,
                255,
            ]) as i32
        })
        .bind(0.0f32)
        .execute(&mut *tx)
        .await?;
    }
    // relations de similarité : LE MÊME graphe kNN que les communautés,
    // filtré au seuil historique 0.10, dédupliqué par paire (poids max).
    // Déterministe : tri par (a, b) avant insertion batch.
    let rels = relation_rows(&features, &graph, 0.10);
    let n_rel = rels.len();
    for chunk in rels.chunks(BATCH) {
        if chunk.is_empty() {
            continue;
        }
        let mut qb = QueryBuilder::new("INSERT INTO relations (a, b, kind, weight) VALUES ");
        for (i, (a, b, w)) in chunk.iter().enumerate() {
            if i > 0 {
                qb.push(", ");
            }
            qb.push("(");
            qb.push_bind(*a);
            qb.push(", ");
            qb.push_bind(*b);
            qb.push(", 'similar', ");
            qb.push_bind(*w);
            qb.push(")");
        }
        qb.push(" ON CONFLICT (a, b) DO UPDATE SET weight = GREATEST(relations.weight, EXCLUDED.weight)");
        qb.build().execute(&mut *tx).await?;
    }
    // Snapshot versionné du layout
    sqlx::query(
        "INSERT INTO layout_snapshots (repo_count, community_count, cluster_count, node_count, relation_count, note)
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(out.stars.len() as i32)
    .bind(out.galaxies.len() as i32)
    .bind(out.clusters.len() as i32)
    .bind(nodes.len() as i32)
    .bind(n_rel as i32)
    .bind(format!("incremental layout ({preserved} positions preserved, rigid translation)"))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(LayoutStats {
        repos: out.stars.len(),
        communities: out.galaxies.len(),
        clusters: out.clusters.len(),
        nodes: nodes.len(),
        relations: n_rel,
    })
}

/// Arêtes de similarité à persister : paires non orientées (ids ordonnés)
/// issues du graphe kNN, de poids ≥ `min_weight`, dédupliquées par paire en
/// conservant le poids maximal (les arêtes sont symétriques avec des poids
/// légèrement différents après troncature à k).
pub fn relation_rows(
    features: &[RepoFeatures],
    graph: &[Vec<(u32, f32)>],
    min_weight: f32,
) -> Vec<(i64, i64, f32)> {
    let mut best: HashMap<(i64, i64), f32> = HashMap::new();
    for (i, nbrs) in graph.iter().enumerate() {
        for &(j, w) in nbrs {
            if w < min_weight || j as usize >= features.len() {
                continue;
            }
            let a = features[i].id;
            let b = features[j as usize].id;
            if a == b {
                continue;
            }
            let key = (a.min(b) as i64, a.max(b) as i64);
            let e = best.entry(key).or_insert(w);
            if *e < w {
                *e = w;
            }
        }
    }
    let mut rows: Vec<((i64, i64), f32)> = best.into_iter().collect();
    rows.sort_unstable_by_key(|(k, _)| *k);
    rows.into_iter().map(|((a, b), w)| (a, b, w)).collect()
}

fn collect_nodes<'a>(node: &'a OctreeNode, out: &mut Vec<&'a OctreeNode>) {
    out.push(node);
    if let Some(children) = &node.children {
        for c in children.iter() {
            collect_nodes(c, out);
        }
    }
}

/// Couleur moyenne des repos contenus dans un nœud (feuilles : via `items` ;
/// internes : moyenne pondérée par count des enfants). Utilisée pour teinter
/// les agrégats de l'octree (évite les voiles gris neutres).
fn node_color(node: &OctreeNode, colors: &[[u8; 3]]) -> [f64; 3] {
    if let Some(children) = &node.children {
        let mut acc = [0.0f64; 3];
        let mut wsum = 0.0f64;
        for c in children.iter() {
            if c.count == 0 {
                continue;
            }
            let cc = node_color(c, colors);
            let w = c.count as f64;
            acc[0] += cc[0] * w;
            acc[1] += cc[1] * w;
            acc[2] += cc[2] * w;
            wsum += w;
        }
        if wsum > 0.0 {
            return [acc[0] / wsum, acc[1] / wsum, acc[2] / wsum];
        }
    }
    let mut acc = [0.0f64; 3];
    let mut n = 0.0f64;
    for &(_, idx) in &node.items {
        let c = colors[idx as usize];
        acc[0] += c[0] as f64;
        acc[1] += c[1] as f64;
        acc[2] += c[2] as f64;
        n += 1.0;
    }
    if n > 0.0 {
        [acc[0] / n, acc[1] / n, acc[2] / n]
    } else {
        [0x8a as f64, 0x8f as f64, 0x98 as f64]
    }
}

/// Recherche à la demande d'un repo non indexé (API) : renvoie son id GitHub.
pub async fn fetch_on_demand(pool: &PgPool, owner_repo: &str, token: Option<String>) -> Result<Option<SearchHitRaw>> {
    let mut client = GitHubClient::new(token)?;
    if let Some(hit) = client.lookup_repo(owner_repo).await? {
        // persiste le minimum pour que l'univers puisse le localiser après re-layout
        sqlx::query(
            "INSERT INTO repos (id, name_with_owner, owner, name, html_url, fetched_at) VALUES ($1,$2,$3,$4,$5, now())
             ON CONFLICT (id) DO UPDATE SET name_with_owner = EXCLUDED.name_with_owner, fetched_at = now()",
        )
        .bind(hit.id as i64)
        .bind(&hit.full_name)
        .bind(hit.full_name.split('/').next().unwrap_or(""))
        .bind(hit.full_name.split('/').nth(1).unwrap_or(""))
        .bind(&hit.url)
        .execute(pool)
        .await?;
        Ok(Some(hit))
    } else {
        Ok(None)
    }
}

/// Flags dérivés des métriques réelles (utilisé aussi par l'API pour les événements cosmiques).
/// Drapeaux visuels dérivés de MÉTRIQUES RÉELLES uniquement.
/// Seuils calibrés sur une fenêtre GH Archive de 28 h :
/// - SUPERNOVA : +20 étoiles sur 7 j (croissance exceptionnellement rapide) ;
/// - COMET : ≥ 25 événements sur 24 h (activité déferlante réelle) ;
/// - PULSING : score d'activité > 0.30 ;
/// - HALO : ≥ 20 000 étoiles (projet majeur).
pub fn flags_from_metrics(stars: u64, stars_gained_7d: i64, events_24h: u64, activity: f32) -> StarFlags {
    let mut f = StarFlags::NONE;
    if stars_gained_7d > 20 {
        f = StarFlags(f.bits() | StarFlags::SUPERNOVA.bits());
    }
    if events_24h >= 25 {
        f = StarFlags(f.bits() | StarFlags::COMET.bits());
    }
    if activity > 0.30 {
        f = StarFlags(f.bits() | StarFlags::PULSING.bits());
    }
    if stars >= 20_000 {
        f = StarFlags(f.bits() | StarFlags::HALO.bits());
    }
    f
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relation_rows_deduplique_filtre_et_trie() {
        let f = |id: u64| RepoFeatures {
            id,
            name: format!("r/{id}"),
            text: "texte quelconque".into(),
            language: None,
            stars: 0,
            forks: 0,
            open_issues: 0,
            activity: 0.0,
            growth: 0.0,
            events_24h: 0,
            stars_gained_24h: 0,
            stars_gained_7d: 0,
        };
        let features = vec![f(10), f(20), f(30)];
        // 0↔1 symétrique (0.50 / 0.40 → max), 1→2 sous le seuil,
        // 2→0 au-dessus, boucle 0→0 ignorée
        let graph = vec![
            vec![(1, 0.50), (0, 0.90)],
            vec![(0, 0.40), (2, 0.05)],
            vec![(0, 0.42)],
        ];
        let rows = relation_rows(&features, &graph, 0.10);
        // paires : (10,20) poids max 0.50, (10,30) 0.42 ; (20,30) exclue
        assert_eq!(rows.len(), 2, "rows = {rows:?}");
        assert_eq!(rows[0], (10, 20, 0.50));
        assert_eq!(rows[1], (10, 30, 0.42));
        // déterminisme bit-à-bit entre deux exécutions
        assert_eq!(rows, relation_rows(&features, &graph, 0.10));
    }

    #[test]
    fn file_de_requetes_diversifiee_et_deterministe() {
        let langs = vec!["Rust".to_string(), "C++".to_string(), "Objective C".to_string()];
        let q = build_search_queue(&langs, 0);
        // 6 strates × (populaire + récent) + 3 langages × 6 strates
        assert_eq!(q.len(), 6 + 6 + 18);
        // les 12 premiers appels couvrent TOUTES les strates (pop puis récent)
        let labels: Vec<&str> = q[..6].iter().map(|s| s.label.as_str()).collect();
        assert_eq!(labels, ["1-49", "50-199", "200-999", "1k-5k", "5k-20k", "20k+"]);
        assert_eq!(q[6].label, "1-49/récent");
        assert_eq!(q[6].sort, "updated");
        assert_eq!(q[0].sort, "stars");
        // encodage des langages à caractères spéciaux
        assert!(q[12].query.contains("language:rust"), "{}", q[12].query);
        assert!(q[18].query.contains("language:c%2B%2B"), "{}", q[18].query);
        assert!(q[24].query.contains("language:objective+c"), "{}", q[24].query);
        // filtre pushed: présent quand demandé, absent sinon
        let with_date = build_search_queue(&[], 30);
        assert!(with_date[6].query.contains("pushed:%3E"), "{}", with_date[6].query);
        assert!(!q[6].query.contains("pushed:"));
        // déterminisme
        assert_eq!(
            build_search_queue(&langs, 0).iter().map(|s| (&s.label, &s.query, s.sort)).collect::<Vec<_>>(),
            q.iter().map(|s| (&s.label, &s.query, s.sort)).collect::<Vec<_>>()
        );
    }

    #[test]
    fn encodage_qualifier() {
        assert_eq!(encode_qualifier_token("C++"), "C%2B%2B");
        assert_eq!(encode_qualifier_token("C#"), "C%23");
        assert_eq!(encode_qualifier_token("Objective C"), "Objective+C");
        assert_eq!(encode_qualifier_token("rust"), "rust");
    }

    #[test]
    fn lang_id_stable() {
        assert_eq!(lang_id("Rust"), lang_id("rust"));
        assert_ne!(lang_id("Rust"), lang_id("Go"));
        assert!(lang_id("Python") > 0);
    }

    #[test]
    fn flags_supernova() {
        let f = flags_from_metrics(1000, 100, 0, 0.0); // +10% en 7j
        assert!(f.contains(StarFlags::SUPERNOVA));
        let f2 = flags_from_metrics(1_000_000, 10, 0, 0.0);
        assert!(!f2.contains(StarFlags::SUPERNOVA));
    }

    #[test]
    fn flags_halo_comet() {
        let f = flags_from_metrics(50_000, 0, 300, 0.9);
        assert!(f.contains(StarFlags::HALO));
        assert!(f.contains(StarFlags::COMET));
        assert!(f.contains(StarFlags::PULSING));
    }
}
