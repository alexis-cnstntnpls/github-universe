//! Pipeline : GH Archive → repos/events → scores → enrichissement API →
//! clustering/positionnement (gu-universe) → persistance PostgreSQL (positions
//! stables, nœuds d'octree, relations).

use crate::gharchive::{fetch_hour, hours_between, HourFetch, HourlyEvents};
use crate::rest::{GitHubClient, SearchHitRaw};
use crate::{activity_score, growth_score};
use anyhow::{Context, Result};
use gu_data_model::{language_color, StarFlags};
use gu_spatial::{NodeCode, Octree, OctreeNode};
use gu_universe::{knn_graph, layout_universe, RepoFeatures, Tfidf};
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
#[cfg(feature = "integration")]
pub async fn hour_status_for_test(pool: &PgPool, hour: chrono::DateTime<chrono::Utc>) -> Option<HourStatus> {
    hour_status(pool, hour).await.expect("lecture ingest_hours")
}

async fn hour_status(pool: &PgPool, hour: chrono::DateTime<chrono::Utc>) -> Result<Option<HourStatus>> {
    let row = sqlx::query("SELECT status FROM ingest_hours WHERE hour = $1")
        .bind(hour)
        .fetch_optional(pool)
        .await?;
    Ok(row.and_then(|r| match r.get::<String, _>("status").as_str() {
        "complete" => Some(HourStatus::Complete),
        "unavailable" => Some(HourStatus::Unavailable),
        "error" => Some(HourStatus::Error),
        _ => None,
    }))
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
        "INSERT INTO ingest_hours (hour, status, repos, events, imported_at)
         VALUES ($1, $2, $3, $4, now())
         ON CONFLICT (hour) DO UPDATE SET
           status = EXCLUDED.status, repos = EXCLUDED.repos,
           events = EXCLUDED.events, imported_at = now()",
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
    let client = reqwest::Client::builder().timeout(std::time::Duration::from_secs(120)).build()?;
    let mut stats = IngestStats { hours: 0, skipped: 0, unavailable: 0, errors: 0, events: 0, repos_touched: 0 };
    for (y, m, d, h) in hours_between(from, to) {
        let date = chrono::NaiveDate::from_ymd_opt(y, m, d).context("date invalide")?;
        let naive = date.and_hms_opt(h, 0, 0).context("heure invalide")?;
        let hour = chrono::DateTime::<chrono::Utc>::from_naive_utc_and_offset(naive, chrono::Utc);

        // heure déjà importée complètement → ne rien retélécharger
        if hour_status(pool, hour).await? == Some(HourStatus::Complete) {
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
                let events: i64 = agg.values().map(|e| e.total()).sum();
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
    agg: &HashMap<(u64, String), HourlyEvents>,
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
    let entries: Vec<(&u64, &String, &HourlyEvents)> = agg.iter().map(|((id, name), e)| (id, name, e)).collect();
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
    let events: i64 = agg.values().map(|e| e.total()).sum();
    set_hour_status(&mut tx, hour, HourStatus::Complete, agg.len(), events).await?;

    tx.commit().await?;
    Ok(())
}

/// Recalcule les scores d'activité / croissance à partir des événements horaires.
pub async fn run_score(pool: &PgPool) -> Result<u64> {
    let res = sqlx::query(
        r#"UPDATE repos r SET
             stars_gained_24h = COALESCE((SELECT SUM(e.stars) FROM repo_events_hourly e WHERE e.repo_id = r.id AND e.hour > now() - interval '24 hours'), 0),
             stars_gained_7d  = COALESCE((SELECT SUM(e.stars) FROM repo_events_hourly e WHERE e.repo_id = r.id AND e.hour > now() - interval '7 days'), 0),
             stars_gained_30d = COALESCE((SELECT SUM(e.stars) FROM repo_events_hourly e WHERE e.repo_id = r.id AND e.hour > now() - interval '30 days'), 0),
             pushes_24h      = COALESCE((SELECT SUM(e.pushes) FROM repo_events_hourly e WHERE e.repo_id = r.id AND e.hour > now() - interval '24 hours'), 0),
             activity_score  = LEAST(
                 LN(GREATEST(COALESCE((SELECT SUM(e.stars + e.pushes + e.commits + e.forks + e.prs + e.issues + e.releases) FROM repo_events_hourly e WHERE e.repo_id = r.id AND e.hour > now() - interval '24 hours'), 0)
                    + 3 * GREATEST(COALESCE((SELECT SUM(e.stars) FROM repo_events_hourly e WHERE e.repo_id = r.id AND e.hour > now() - interval '24 hours'), 0), 0), 1)) / 9.0,
                 1.0)
           WHERE EXISTS (SELECT 1 FROM repo_events_hourly e WHERE e.repo_id = r.id)"#,
    )
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}

/// Enrichit les `top` repos les plus étoilés via l'API search (1 appel / 100 repos).
/// `readme_top` : nombre de repos (parmi les plus populaires) dont on récupère
/// aussi le README (1 appel core chacun — coûteux en rate limit).
pub async fn run_enrich(pool: &PgPool, top: usize, readme_top: usize, token: Option<String>) -> Result<usize> {
    let mut client = GitHubClient::new(token)?;
    let hits = client.search_top_by_stars(top).await?;
    tracing::info!("{} repos trouvés via search API", hits.len());
    let mut n = 0;
    for (i, hit) in hits.iter().enumerate() {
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
        n += 1;
        if i < readme_top {
            match client.fetch_readme_excerpt(&hit.full_name, 4000).await {
                Some(excerpt) => {
                    sqlx::query("UPDATE repos SET readme_excerpt = $2 WHERE id = $1")
                        .bind(hit.id as i64)
                        .bind(excerpt)
                        .execute(pool)
                        .await?;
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
    run_score(pool).await?;
    Ok(n)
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
        let text = format!(
            "{} {} {}",
            r.description.as_deref().unwrap_or(""),
            r.readme_excerpt.as_deref().unwrap_or(""),
            topics.join(" ")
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
    let out = layout_universe(&features);

    // ---- persistance ----
    let mut tx = pool.begin().await?;
    sqlx::query("TRUNCATE communities, clusters, nodes, relations RESTART IDENTITY CASCADE").execute(&mut *tx).await?;
    // galaxies
    for g in &out.galaxies {
        let hex = format!("#{:02x}{:02x}{:02x}", g.color[0], g.color[1], g.color[2]);
        let shape = format!("{:?}", g.shape).to_lowercase();
        sqlx::query(
            "INSERT INTO communities (id, name, color, center, radius, shape, repo_count, basis_u, basis_v, basis_n)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)
             ON CONFLICT (id) DO UPDATE SET name=EXCLUDED.name, color=EXCLUDED.color, center=EXCLUDED.center,
               radius=EXCLUDED.radius, shape=EXCLUDED.shape, repo_count=EXCLUDED.repo_count,
               basis_u=EXCLUDED.basis_u, basis_v=EXCLUDED.basis_v, basis_n=EXCLUDED.basis_n",
        )
        .bind(g.id as i32)
        .bind(&g.label)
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
    let octree = Octree::build(&points, 12, 32);
    let mut nodes = Vec::new();
    collect_nodes(&octree.root, &mut nodes);
    for n in &nodes {
        sqlx::query(
            "INSERT INTO nodes (code, depth, anchor, half_size, count, centroid, color, activity) VALUES ($1,$2,$3,$4,$5,$6,$7,$8)
             ON CONFLICT (code) DO UPDATE SET count=EXCLUDED.count, centroid=EXCLUDED.centroid, color=EXCLUDED.color, activity=EXCLUDED.activity",
        )
        .bind(n.code.code as i64)
        .bind(n.code.depth as i16)
        .bind(&n.code.center())
        .bind(n.code.half_size())
        .bind(n.count as i32)
        .bind(&[n.centroid.x, n.centroid.y, n.centroid.z])
        .bind(0i32) // couleur calculée à la volée côté API si besoin
        .bind(0.0f32)
        .execute(&mut *tx)
        .await?;
    }
    // relations de similarité (k-NN TF-IDF, déterministe)
    let texts: Vec<String> = features
        .iter()
        .map(|r| {
            let lang = r.language.clone().unwrap_or_default().replace(' ', "_");
            format!("{} {} {}", r.text, lang, lang)
        })
        .collect();
    let (tfidf, vecs) = Tfidf::build(&texts, 4000);
    let _ = tfidf;
    let graph = knn_graph(&vecs, 8, 0.10);
    let mut n_rel = 0usize;
    for (i, neighbors) in graph.iter().enumerate() {
        for (j, w) in neighbors {
            let a = features[i].id.min(features[*j as usize].id) as i64;
            let b = features[i].id.max(features[*j as usize].id) as i64;
            if a == b { continue; }
            sqlx::query("INSERT INTO relations (a, b, kind, weight) VALUES ($1,$2,'similar',$3) ON CONFLICT (a,b) DO UPDATE SET weight = GREATEST(relations.weight, EXCLUDED.weight)")
                .bind(a).bind(b).bind(*w as f32)
                .execute(&mut *tx)
                .await?;
            n_rel += 1;
        }
    }
    tx.commit().await?;
    Ok(LayoutStats {
        repos: out.stars.len(),
        communities: out.galaxies.len(),
        clusters: out.clusters.len(),
        nodes: nodes.len(),
        relations: n_rel,
    })
}

fn collect_nodes<'a>(node: &'a OctreeNode, out: &mut Vec<&'a OctreeNode>) {
    out.push(node);
    if let Some(children) = &node.children {
        for c in children.iter() {
            collect_nodes(c, out);
        }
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
