//! # gu-api
//!
//! API REST d'GitHub Universe (axum + PostgreSQL) :
//! - `/api/meta`, `/api/stats`, `/api/galaxies` : métadonnées de l'univers ;
//! - `/api/region?depth=&code=` : tuile binaire GUR1 streamée (étoiles/aggrégats/liens) ;
//! - `/api/repo/{id}` : fiche détaillée + repos similaires + relations ;
//! - `/api/search?q=` : recherche floue (pg_trgm) ;
//! - `/api/fetch?repo=owner/name` : récupération à la demande via l'API GitHub.
//!
//! Toutes les données servies proviennent de GitHub (API REST / GH Archive) ;
//! les champs inconnus sont null, jamais inventés.

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use gu_data_model::wire::{RegionTile, WireAgg, WireLink, WireStar};
use gu_data_model::{
    DataCoverage, GalaxyInfo, GlobalStats, LangCount, Population, RelationKind, RepoDetail,
    RepoRelation, SearchHit, SimilarRepo, UniverseMeta, language_color, language_id,
};
use serde::Deserialize;
use sqlx::{PgPool, Row};

pub mod fetch;

#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub token: Option<String>,
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/api/meta", get(meta))
        .route("/api/stats", get(stats))
        .route("/api/galaxies", get(galaxies))
        .route("/api/languages", get(languages))
        .route("/api/region", get(region))
        .route("/api/repo/{id}", get(repo_detail))
        .route("/api/repo/{id}/history", get(repo_history))
        .route("/api/search", get(search))
        .route("/api/galaxy/{id}", get(galaxy_detail))
        .route("/api/fetch", get(fetch_repo))
        .with_state(state)
}

// ---------------------------------------------------------------------------
// Constantes de streaming
// ---------------------------------------------------------------------------

/// Profondeur minimale pour envoyer les étoiles d'un nœud qui a des enfants.
pub const MIN_STAR_DEPTH: u8 = 3;
/// Profondeur à partir de laquelle les noms sont inclus.
pub const NAME_DEPTH: u8 = 3;
/// Nombre max d'étoiles par tuile.
pub const MAX_STARS_PER_TILE: usize = 4000;
/// Nombre max de liens par tuile profonde.
pub const MAX_LINKS_PER_TILE: usize = 2000;
/// Nombre d'étoiles échantillonnées dans les tuiles très peuplées : ce nuage de
/// points (vraies positions de repos) dessine la forme des galaxies lointaines.
pub const GALAXY_SAMPLE: usize = 320;
/// Bit de drapeau « étoile échantillonnée » (preview de forme, non cliquable,
/// s'estompe dès que les tuiles enfants sont chargées).
pub const FLAG_SAMPLED: u8 = 64;

// ---------------------------------------------------------------------------
// /api/meta
// ---------------------------------------------------------------------------

async fn meta(State(st): State<AppState>) -> Result<Json<UniverseMeta>, StatusCode> {
    let row = sqlx::query(
        r#"SELECT count(*) AS n, COALESCE(sum(stars),0) AS stars, max(fetched_at) AS fetched
           FROM repos"#,
    )
    .fetch_one(&st.pool)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let n: i64 = row.get("n");
    let stars: i64 = row.get("stars");
    let fetched: Option<chrono::DateTime<chrono::Utc>> = row.get("fetched");
    let g = sqlx::query("SELECT count(*) AS n FROM communities")
        .fetch_one(&st.pool)
        .await
        .ok();
    let c = sqlx::query("SELECT count(*) AS n FROM clusters")
        .fetch_one(&st.pool)
        .await
        .ok();
    // Fenêtre d'archive depuis le registre horaire (1 ligne/heure) plutôt
    // qu'un SUM sur des millions de lignes d'événements à chaque requête.
    let ev = sqlx::query(
        "SELECT min(hour) AS a, max(hour) AS b, COALESCE(sum(events),0)::bigint AS n \
         FROM ingest_hours WHERE status = 'complete'",
    )
        .fetch_one(&st.pool)
        .await
        .ok();
    let (win, evn) = match ev {
        Some(r) => {
            let a: Option<chrono::DateTime<chrono::Utc>> = r.get("a");
            let b: Option<chrono::DateTime<chrono::Utc>> = r.get("b");
            let n: i64 = r.get("n");
            (
                match (a, b) {
                    (Some(a), Some(b)) => format!(
                        "{} .. {} ({} événements)",
                        a.format("%Y-%m-%dT%H:%MZ"),
                        b.format("%Y-%m-%dT%H:%MZ"),
                        n
                    ),
                    _ => "aucun événement ingéré".to_string(),
                },
                n as u64,
            )
        }
        None => ("aucun événement ingéré".to_string(), 0),
    };
    Ok(Json(UniverseMeta {
        format_version: 1,
        generated_at: fetched
            .map(|f| f.to_rfc3339())
            .unwrap_or_else(|| "jamais".into()),
        data_freshness: win.clone(),
        total_repos: n as u64,
        total_stars: stars as u64,
        total_galaxies: g.map(|r| r.get::<i64, _>("n") as u32).unwrap_or(0),
        total_clusters: c.map(|r| r.get::<i64, _>("n") as u32).unwrap_or(0),
        events_window: win,
        source: format!("GitHub REST API + GH Archive ({} événements)", evn),
        universe_half_extent: gu_spatial::UNIVERSE_HALF_EXTENT,
        octree_max_depth: gu_spatial::MAX_DEPTH,
    }))
}

// ---------------------------------------------------------------------------
// Couverture réelle de la collecte GH Archive
// ---------------------------------------------------------------------------

/// Heures attendues par fenêtre : 24 h = 24 heures, 7 j = 168, 30 j = 720.
const EXPECTED_H_24H: i64 = 24;
const EXPECTED_H_7D: i64 = 168;
const EXPECTED_H_30D: i64 = 720;

/// Mesure la couverture RÉELLE de la collecte : heures distinctes ingérées
/// par fenêtre. Une fenêtre est « couverte » uniquement si toutes ses heures
/// y sont présentes — 28 heures dispersées ne couvrent PAS un 7 jours.
async fn data_coverage(pool: &sqlx::PgPool) -> DataCoverage {
    // COUVERTURE RÉELLE DEPUIS ingest_hours (audit P1) :
    // - `status = 'complete'` uniquement : une heure partiellement importée
    //   (crash, import interrompu) ne compte PAS comme couverte ;
    // - une heure VIDES mais correctement importée (aucun événement public)
    //   EST couverte — le décompte sur repo_events_hourly la comptait
    //   manquante à tort (elle n'y laisse aucune ligne) ;
    // - une heure marquée `error`/`unavailable` reste exclue des fenêtres.
    // Les fenêtres sont ancrées sur la DERNIÈRE HEURE ARCHIVÉE (max hour
    // complete), pas sur now() : GH Archive a ~24 h de retard, ancrer sur
    // now() rendrait la fenêtre 24 h vide à tort alors que les 24 dernières
    // heures archivées sont bien couvertes.
    let r = sqlx::query(
        r#"SELECT
             count(*)::bigint AS h,
             min(hour) AS a,
             max(hour) AS b,
             count(*) FILTER (WHERE hour > (SELECT max(hour) FROM ingest_hours WHERE status = 'complete') - interval '24 hours')::bigint AS h24,
             count(*) FILTER (WHERE hour > (SELECT max(hour) FROM ingest_hours WHERE status = 'complete') - interval '7 days')::bigint AS h7,
             count(*) FILTER (WHERE hour > (SELECT max(hour) FROM ingest_hours WHERE status = 'complete') - interval '30 days')::bigint AS h30
           FROM ingest_hours WHERE status = 'complete'"#,
    )
    .fetch_one(pool)
    .await;
    let r = match r {
        Ok(r) => r,
        Err(_) => {
            // base indisponible : aucune fenêtre couverte, aucune heure ingérée
            return DataCoverage {
                hours_ingested: 0,
                first_hour: None,
                last_hour: None,
                covered_24h: false,
                covered_7d: false,
                covered_30d: false,
            };
        }
    };
    let h: i64 = r.get("h");
    let a: Option<chrono::DateTime<chrono::Utc>> = r.get("a");
    let b: Option<chrono::DateTime<chrono::Utc>> = r.get("b");
    let h24: i64 = r.get("h24");
    let h7: i64 = r.get("h7");
    let h30: i64 = r.get("h30");
    DataCoverage {
        hours_ingested: h,
        first_hour: a.map(|d| d.to_rfc3339()),
        last_hour: b.map(|d| d.to_rfc3339()),
        covered_24h: h24 >= EXPECTED_H_24H,
        covered_7d: h7 >= EXPECTED_H_7D,
        covered_30d: h30 >= EXPECTED_H_30D,
    }
}

// ---------------------------------------------------------------------------
// /api/stats
// ---------------------------------------------------------------------------

async fn stats(State(st): State<AppState>) -> Result<Json<GlobalStats>, StatusCode> {
    let row = sqlx::query("SELECT count(*) AS n, COALESCE(sum(stars),0) AS stars FROM repos")
        .fetch_one(&st.pool)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let events: i64 = sqlx::query(
        "SELECT COALESCE(sum(stars+pushes+forks+prs+issues+releases),0) FROM repo_events_hourly",
    )
    .fetch_one(&st.pool)
    .await
    .map(|r| r.get(0))
    .unwrap_or(0);
    let langs = sqlx::query(
        "SELECT language AS language, count(*) AS count, COALESCE(sum(stars),0) AS stars FROM repos WHERE language IS NOT NULL GROUP BY language ORDER BY stars DESC LIMIT 20",
    )
    .fetch_all(&st.pool)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let top_languages = langs
        .iter()
        .map(|r| LangCount {
            language: r.get("language"),
            count: r.get::<i64, _>("count") as u64,
            stars: r.get::<i64, _>("stars") as u64, // sum(stars) -> INT8
        })
        .collect();
    let growing = sqlx::query(
        r#"SELECT id, name_with_owner, stars, language, description, pos FROM repos
           WHERE stars_gained_7d IS NOT NULL AND pos IS NOT NULL
           ORDER BY stars_gained_7d DESC NULLS LAST LIMIT 10"#,
    )
    .fetch_all(&st.pool)
    .await
    .unwrap_or_default();
    let fastest_growing_7d = growing
        .iter()
        .map(|r| SearchHit {
            id: r.get::<i64, _>("id") as u64,
            name: r.get("name_with_owner"),
            description: r.get("description"),
            stars: r.get::<i32, _>("stars") as u64,
            language: r.get("language"),
            pos: r
                .get::<Option<Vec<f64>>, _>("pos")
                .unwrap_or_default()
                .try_into()
                .unwrap_or([0.0; 3]),
            score: 0.0,
        })
        .collect();
    let active = sqlx::query(
        r#"SELECT id, name_with_owner, stars, language, description, pos, activity_score FROM repos
           WHERE activity_score IS NOT NULL AND pos IS NOT NULL
           ORDER BY activity_score DESC LIMIT 10"#,
    )
    .fetch_all(&st.pool)
    .await
    .unwrap_or_default();
    let most_active_24h = active
        .iter()
        .map(|r| SearchHit {
            id: r.get::<i64, _>("id") as u64,
            name: r.get("name_with_owner"),
            description: r.get("description"),
            stars: r.get::<i32, _>("stars") as u64,
            language: r.get("language"),
            pos: r
                .get::<Option<Vec<f64>>, _>("pos")
                .unwrap_or_default()
                .try_into()
                .unwrap_or([0.0; 3]),
            score: r.get::<Option<f64>, _>("activity_score").unwrap_or(0.0) as f32,
        })
        .collect();
    let gals = galaxies(State(st.clone()))
        .await
        .ok()
        .map(|j| j.0)
        .unwrap_or_default();
    // périmètres DIFFÉRENCIÉS (audit P1) : observés ≠ enrichis ≠ classifiés ≠
    // positionnés — jamais présenter les observés comme indexés
    let pop = sqlx::query_as::<_, (i64, i64, i64, i64)>(
        r#"SELECT
             (SELECT count(*) FROM repos),
             (SELECT count(*) FROM repos WHERE enriched),
             (SELECT count(*) FROM repos WHERE community_id IS NOT NULL),
             (SELECT count(*) FROM repos WHERE pos IS NOT NULL)"#,
    )
    .fetch_one(&st.pool)
    .await
    .map(|(o, e, c, p)| Population {
        observed: o as u64,
        enriched: e as u64,
        classified: c as u64,
        positioned: p as u64,
    })
    .unwrap_or(Population {
        observed: 0,
        enriched: 0,
        classified: 0,
        positioned: 0,
    });
    // couverture réelle : ne présente JAMAIS une fenêtre non couverte comme
    // une tendance 7 j valide
    let coverage = data_coverage(&st.pool).await;
    let fastest_growing_7d = if coverage.covered_7d {
        fastest_growing_7d
    } else {
        Vec::new() // fenêtre 7 j non couverte : pas de classement "croissance 7 j"
    };
    Ok(Json(GlobalStats {
        repos_indexed: row.get::<i64, _>("n") as u64,
        events_processed: events as u64,
        stars_total: row.get::<i64, _>("stars") as u64,
        top_languages,
        fastest_growing_7d,
        most_active_24h,
        newest_galaxies: gals,
        data_coverage: coverage,
        population: pop,
    }))
}

// ---------------------------------------------------------------------------
// /api/galaxy/{id} — fiche galaxie (données réelles de la communauté)
// ---------------------------------------------------------------------------

#[derive(serde::Serialize)]
pub struct GalaxyLang {
    pub language: String,
    pub count: i64,
    pub stars: i64,
}

#[derive(serde::Serialize)]
pub struct GalaxyRepo {
    pub id: u64,
    pub name: String,
    pub description: Option<String>,
    pub stars: i64,
    pub language: Option<String>,
    pub pos: Option<Vec<f64>>,
    pub gained_24h: Option<i64>,
}

#[derive(serde::Serialize)]
pub struct GalaxyDetail {
    pub id: i32,
    pub name: String,
    pub color: String,
    pub center: Vec<f64>,
    pub radius: f64,
    pub shape: String,
    pub repo_count: i64,
    pub indexed_count: i64, // repos réellement positionnés (pos non null)
    pub languages: Vec<GalaxyLang>,
    pub top_repos: Vec<GalaxyRepo>,
    /// projets en croissance « 24 h » — VIDE si la fenêtre 24 h n'est PAS
    /// effectivement couverte (heures complètes d'archive) : on ne présente
    /// jamais une croissance mesurée sur une fenêtre trouée (audit P1).
    pub growing: Vec<GalaxyRepo>,
    /// heures COMPLÈTES réellement ingérées (ingest_hours, status complete)
    pub coverage_hours: i64,
    /// la fenêtre 24 h est-elle entièrement couverte ?
    pub covered_24h: bool,
    pub neighbors: Vec<GalaxyNeighbor>,
}

#[derive(serde::Serialize)]
pub struct GalaxyNeighbor {
    pub id: i32,
    pub name: String,
    pub distance: f64,
}

async fn galaxy_detail(
    State(st): State<AppState>,
    axum::extract::Path(id): axum::extract::Path<i32>,
) -> Result<Json<GalaxyDetail>, StatusCode> {
    
    let g = sqlx::query(
        "SELECT id, name, color, center, radius, shape, repo_count FROM communities WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(&st.pool)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
    .ok_or(StatusCode::NOT_FOUND)?;

    let langs = sqlx::query(
        "SELECT language, count(*) AS count, COALESCE(sum(stars),0) AS stars FROM repos
         WHERE community_id = $1 AND language IS NOT NULL
         GROUP BY language ORDER BY stars DESC NULLS LAST LIMIT 6",
    )
    .bind(id)
    .fetch_all(&st.pool)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let indexed: (i64,) =
        sqlx::query_as("SELECT count(*) FROM repos WHERE community_id = $1 AND pos IS NOT NULL")
            .bind(id)
            .fetch_one(&st.pool)
            .await
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let map_rows = |rows: Vec<sqlx::postgres::PgRow>| {
        rows.iter()
            .map(|r| GalaxyRepo {
                id: r.get::<i64, _>("id") as u64,
                name: r.get("name_with_owner"),
                description: r.get("description"),
                stars: r.get::<i32, _>("stars") as i64, // INT4 en base (jamais i64 direct)
                language: r.get("language"),
                pos: r.get::<Option<Vec<f64>>, _>("pos"),
                gained_24h: r
                    .get::<Option<i32>, _>("stars_gained_24h")
                    .map(|v| v as i64),
            })
            .collect()
    };

    let top = sqlx::query(
        r#"SELECT id, name_with_owner, description, stars, language, pos, stars_gained_24h
           FROM repos WHERE community_id = $1 AND pos IS NOT NULL
           ORDER BY stars DESC NULLS LAST LIMIT 20"#,
    )
    .bind(id)
    .fetch_all(&st.pool)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    // couverture RÉELLE : heures COMPLÈTES d'ingest_hours (status complete) ;
    // une heure vide mais correctement importée compte, une heure partielle non.
    let coverage = data_coverage(&st.pool).await;
    // Croissance 24 h : ne présente les projets en croissance QUE si la
    // fenêtre 24 h est réellement couverte — sinon stars_gained_24h ne
    // mesure qu'un fragment de fenêtre (audit P1).
    let growing: Vec<GalaxyRepo> = if coverage.covered_24h {
        let rows = sqlx::query(
            r#"SELECT id, name_with_owner, description, stars, language, pos, stars_gained_24h
               FROM repos WHERE community_id = $1 AND pos IS NOT NULL
                 AND stars_gained_24h IS NOT NULL AND stars_gained_24h > 0
               ORDER BY stars_gained_24h DESC NULLS LAST LIMIT 10"#,
        )
        .bind(id)
        .fetch_all(&st.pool)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        map_rows(rows)
    } else {
        Vec::new() // fenêtre non couverte : pas de « croissance 24 h »
    };

    // voisines : distance euclidienne des centres (vraies positions)
    let center: Vec<f64> = g.get::<Vec<f64>, _>("center");
    let neighbors = sqlx::query(
        r#"SELECT id, name, center FROM communities WHERE id != $1
           ORDER BY ((center[1]-$2)*(center[1]-$2) + (center[2]-$3)*(center[2]-$3) + (center[3]-$4)*(center[3]-$4)) ASC
           LIMIT 5"#,
    )
    .bind(id)
    .bind(center.first().copied().unwrap_or(0.0))
    .bind(center.get(1).copied().unwrap_or(0.0))
    .bind(center.get(2).copied().unwrap_or(0.0))
    .fetch_all(&st.pool)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let neighbors: Vec<GalaxyNeighbor> = neighbors
        .iter()
        .map(|r| {
            let c: Vec<f64> = r.get("center");
            let dx = c.first().copied().unwrap_or(0.0) - center.first().copied().unwrap_or(0.0);
            let dy = c.get(1).copied().unwrap_or(0.0) - center.get(1).copied().unwrap_or(0.0);
            let dz = c.get(2).copied().unwrap_or(0.0) - center.get(2).copied().unwrap_or(0.0);
            GalaxyNeighbor {
                id: r.get("id"),
                name: r.get("name"),
                distance: (dx * dx + dy * dy + dz * dz).sqrt(),
            }
        })
        .collect();

    Ok(Json(GalaxyDetail {
        id: r2id(&g),
        name: g.get("name"),
        color: g.get("color"),
        center,
        radius: g.get("radius"),
        shape: g.get("shape"),
        repo_count: g.get::<i32, _>("repo_count") as i64,
        indexed_count: indexed.0,
        languages: langs
            .iter()
            .map(|r| GalaxyLang {
                language: r.get("language"),
                count: r.get("count"),
                stars: r.get("stars"),
            })
            .collect(),
        top_repos: map_rows(top),
        growing,
        coverage_hours: coverage.hours_ingested,
        covered_24h: coverage.covered_24h,
        neighbors,
    }))
}

fn r2id(r: &sqlx::postgres::PgRow) -> i32 {
    r.get("id")
}

// ---------------------------------------------------------------------------
// /api/galaxies
// ---------------------------------------------------------------------------

async fn galaxies(State(st): State<AppState>) -> Result<Json<Vec<GalaxyInfo>>, StatusCode> {
    // activité réelle de la galaxie = max des activity_score de ses repos
    // positionnés (fenêtres ancrées sur la dernière heure archivée, voir
    // run_score) — jamais une valeur fictive
    let rows = sqlx::query(
        r#"SELECT c.id, c.name, c.keywords, c.color, c.center, c.radius, c.shape, c.repo_count,
                  c.basis_u, c.basis_v, c.basis_n,
                  COALESCE(MAX(r.activity_score), 0.0) AS activity
           FROM communities c
           LEFT JOIN repos r ON r.community_id = c.id AND r.pos IS NOT NULL AND r.activity_score IS NOT NULL
           GROUP BY c.id
           ORDER BY c.repo_count DESC"#,
    )
        .fetch_all(&st.pool)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let hex: String = r.get("color");
        let color = [
            u8::from_str_radix(hex.get(1..3).unwrap_or("88"), 16).unwrap_or(0x88),
            u8::from_str_radix(hex.get(3..5).unwrap_or("88"), 16).unwrap_or(0x88),
            u8::from_str_radix(hex.get(5..7).unwrap_or("98"), 16).unwrap_or(0x98),
        ];
        let shape = match r.get::<String, _>("shape").as_str() {
            "spiral" => gu_data_model::GalaxyShape::Spiral,
            "elliptical" => gu_data_model::GalaxyShape::Elliptical,
            "irregular" => gu_data_model::GalaxyShape::Irregular,
            "ring" => gu_data_model::GalaxyShape::Ring,
            _ => gu_data_model::GalaxyShape::Cloud,
        };
        out.push(GalaxyInfo {
            id: r.get::<i32, _>("id") as u32,
            label: r.get("name"),
            keywords: r.try_get::<Vec<String>, _>("keywords").unwrap_or_default(),
            color,
            centroid: r
                .get::<Vec<f64>, _>("center")
                .try_into()
                .unwrap_or([0.0; 3]),
            radius: r.get("radius"),
            count: r.get::<i32, _>("repo_count") as u64,
            shape,
            activity: r.get::<f64, _>("activity") as f32,
            basis: [
                r.get::<Vec<f64>, _>("basis_u")
                    .try_into()
                    .unwrap_or([1.0, 0.0, 0.0]),
                r.get::<Vec<f64>, _>("basis_v")
                    .try_into()
                    .unwrap_or([0.0, 0.0, 1.0]),
                r.get::<Vec<f64>, _>("basis_n")
                    .try_into()
                    .unwrap_or([0.0, 1.0, 0.0]),
            ],
        });
    }
    Ok(Json(out))
}

// ---------------------------------------------------------------------------
// /api/languages — langages réels observés, avec id stable (FNV) et couleur
// ---------------------------------------------------------------------------

#[derive(serde::Serialize)]
struct LangInfo {
    id: u32,
    name: String,
    color: [u8; 3],
    count: i64,
    stars: i64,
}

async fn languages(State(st): State<AppState>) -> Result<Json<Vec<LangInfo>>, StatusCode> {
    let rows = sqlx::query(
        r#"SELECT language AS name, count(*) AS n, COALESCE(sum(stars),0) AS s
           FROM repos WHERE language IS NOT NULL AND stars > 0
           GROUP BY language ORDER BY s DESC, n DESC LIMIT 30"#,
    )
    .fetch_all(&st.pool)
    .await
    .map_err(|e| {
        tracing::error!("languages query failed: {e:#}");
        StatusCode::INTERNAL_SERVER_ERROR
    })?;
    let out: Vec<LangInfo> = rows
        .iter()
        .map(|r| {
            let name: String = r.get("name");
            LangInfo {
                id: language_id(&name) as u32,
                color: language_color(&name),
                count: r.get("n"),
                stars: r.get("s"),
                name,
            }
        })
        .collect();
    Ok(Json(out))
}

// ---------------------------------------------------------------------------
// /api/region — tuile binaire GUR1
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct RegionQuery {
    depth: u8,
    code: u64,
}

async fn region(State(st): State<AppState>, Query(q): Query<RegionQuery>) -> Response {
    match build_region(&st.pool, q.depth, q.code).await {
        Ok(Some(tile)) => {
            let bytes = tile.encode();
            (
                StatusCode::OK,
                [(header::CONTENT_TYPE, "application/octet-stream")],
                bytes,
            )
                .into_response()
        }
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(e) => {
            tracing::error!("region {} / {}: {e:#}", q.depth, q.code);
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/// Construit une tuile : aggs[0] = le nœud lui-même, puis ses 8 enfants ;
/// étoiles si le nœud est assez profond et peu peuplé ; liens en profondeur.
pub async fn build_region(
    pool: &PgPool,
    depth: u8,
    code: u64,
) -> Result<Option<RegionTile>, sqlx::Error> {
    let node = sqlx::query(
        "SELECT code, depth, anchor, half_size, count, centroid, activity, color FROM nodes WHERE code = $1 AND depth = $2",
    )
    .bind(code as i64)
    .bind(depth as i16)
    .fetch_optional(pool)
    .await?;
    let Some(node) = node else { return Ok(None) };
    let anchor: Vec<f64> = node.get("anchor");
    let anchor = [anchor[0], anchor[1], anchor[2]];
    let half: f64 = node.get("half_size");
    let count: i32 = node.get("count");
    let centroid: Vec<f64> = node.get("centroid");

    // Keep the wire invariant: index 0 is always the self aggregate, then
    // every real child. Hide central statistical blobs visually using bit 7
    // instead of deleting topology (the client traverses children at skip(1)).
    const AGG_HIDDEN: u8 = 128;
    let central_artefact = depth == 0
        || (depth == 1 && centroid.iter().map(|v| v * v).sum::<f64>() < 5.0e5_f64.powi(2));
    let mut aggs = vec![WireAgg {
        code,
        count: count as u32,
        centroid: [
            (centroid[0] - anchor[0]) as f32,
            (centroid[1] - anchor[1]) as f32,
            (centroid[2] - anchor[2]) as f32,
        ],
        size: (half * 2.0) as f32,
        color: node
            .get::<Option<i32>, _>("color")
            .map(|c| c as u32)
            .filter(|c| *c != 0)
            .unwrap_or(0x8899bbff),
        activity: node.get::<Option<f32>, _>("activity").unwrap_or(0.0),
        flags: if central_artefact { AGG_HIDDEN } else { 0 },
        _pad: [0; 3],
    }];
    let children = sqlx::query(
        "SELECT code, count, centroid, activity, color FROM nodes WHERE depth = $1 AND (code >> 3) = $2 ORDER BY count DESC LIMIT 8",
    )
    .bind((depth + 1) as i16)
    .bind(code as i64)
    .fetch_all(pool)
    .await?;
    for c in children {
        let ccode: i64 = c.get("code");
        let ccount: i32 = c.get("count");
        let ccent: Vec<f64> = c.get("centroid");
        let central_child =
            depth == 0 && ccent.iter().map(|v| v * v).sum::<f64>() < 5.0e5_f64.powi(2);
        aggs.push(WireAgg {
            code: ccode as u64,
            count: ccount as u32,
            centroid: [
                (ccent[0] - anchor[0]) as f32,
                (ccent[1] - anchor[1]) as f32,
                (ccent[2] - anchor[2]) as f32,
            ],
            size: half as f32,
            color: c
                .get::<Option<i32>, _>("color")
                .map(|v| v as u32)
                .filter(|v| *v != 0)
                .unwrap_or(0x8899bbff),
            activity: c.get::<Option<f32>, _>("activity").unwrap_or(0.0),
            flags: if central_child { AGG_HIDDEN } else { 0 },
            _pad: [0; 3],
        });
    }

    // étoiles du nœud : exhaustives si feuille/assez profond et peu peuplé,
    // sinon ÉCHANTILLON en stride sur id (déterministe, spatialement réparti)
    // pour que les galaxies lointaines montrent leur vraie forme (nuage de points).
    let mut stars: Vec<WireStar> = Vec::new();
    let mut names: Vec<String> = Vec::new();
    let is_leaf = aggs.len() <= 1; // seul l'agg "self" -> pas d'enfants
    let full_stars = count as usize <= MAX_STARS_PER_TILE && (is_leaf || depth >= MIN_STAR_DEPTH);
    let sampled = !full_stars;
    let stride = if sampled {
        (count as usize / GALAXY_SAMPLE).max(1)
    } else {
        1
    };
    let limit = if sampled {
        GALAXY_SAMPLE
    } else {
        MAX_STARS_PER_TILE
    };
    if count > 0 {
        let rows = sqlx::query(
            r#"SELECT id, name_with_owner, pos, size_log, flags, language, stars, activity_score,
                      COALESCE(stars_gained_7d,0) AS g7,
                      COALESCE(community_id, 0) AS cid
               FROM repos
               WHERE pos IS NOT NULL
                 AND pos[1] >= $1 AND pos[1] <= $2
                 AND pos[2] >= $3 AND pos[2] <= $4
                 AND pos[3] >= $5 AND pos[3] <= $6
                 AND (id % $8) = 0
               ORDER BY stars DESC
               LIMIT $7"#,
        )
        .bind(anchor[0] - half)
        .bind(anchor[0] + half)
        .bind(anchor[1] - half)
        .bind(anchor[1] + half)
        .bind(anchor[2] - half)
        .bind(anchor[2] + half)
        .bind(limit as i64)
        .bind(stride as i64)
        .fetch_all(pool)
        .await?;
        let with_names = !sampled && depth >= NAME_DEPTH;
        for r in &rows {
            let id: i64 = r.get("id");
            let name: String = r.get("name_with_owner");
            let pos: Vec<f64> = r.get("pos");
            let size_log: Option<f32> = r.get("size_log");
            let flags: i16 = r.get("flags");
            let lang: Option<String> = r.get("language");
            let stars_n: i32 = r.get("stars");
            let act: Option<f64> = r.get("activity_score");
            let g7: i32 = r.get("g7");
            let cid: i32 = r.get("cid");
            let growth = if stars_n > 0 && g7 > 0 {
                ((g7 as f64 / (stars_n as f64 + 1.0)) * 20.0)
                    .ln()
                    .max(0.0)
                    .min(6.0) as f32
            } else {
                0.0
            };
            let activity = act.unwrap_or(0.0) as f32;
            let c = lang
                .as_deref()
                .map(language_color)
                .unwrap_or([0x8a, 0x8f, 0x98]);
            let mut ws = WireStar {
                id: id as u64,
                pos: [
                    (pos[0] - anchor[0]) as f32,
                    (pos[1] - anchor[1]) as f32,
                    (pos[2] - anchor[2]) as f32,
                ],
                size: size_log.unwrap_or(1.0),
                color: u32::from_le_bytes([c[0], c[1], c[2], 255]),
                pulse: activity * std::f32::consts::TAU,
                intensity: (0.15 + growth * 0.16).min(1.2),
                lang: lang.as_deref().map(language_id).unwrap_or(0),
                stars_log: ((stars_n as f64 + 1.0).log10() * 100.0) as u16,
                flags: flags as u8 | if sampled { FLAG_SAMPLED } else { 0 },
                // identité de communauté RÉELLE (u16 : cap défensif)
                community: (cid.clamp(0, 65535)) as u16,
                _pad: [0; 5],
            };
            if with_names {
                names.push(name);
            }
            stars.push(ws);
            let _ = &mut ws;
        }
    }

    // liens entre étoiles du nœud (tuiles profondes)
    let mut links: Vec<WireLink> = Vec::new();
    if depth >= NAME_DEPTH && !stars.is_empty() {
        let ids: Vec<i64> = stars.iter().map(|s| s.id as i64).collect();
        let rows = sqlx::query(
            "SELECT a, b, kind, weight FROM relations WHERE a = ANY($1) ORDER BY weight DESC LIMIT $2",
        )
        .bind(&ids)
        .bind(MAX_LINKS_PER_TILE as i64)
        .fetch_all(pool)
        .await?;
        for r in rows {
            links.push(WireLink {
                a: r.get::<i64, _>("a") as u64,
                b: r.get::<i64, _>("b") as u64,
                weight: r.get("weight"),
                _pad: [0; 4],
            });
        }
    }

    // Recenter the visible self aggregate only, never a child or hidden placeholder.
    if sampled && !stars.is_empty() && !central_artefact {
        let mut sum = [0f64; 3];
        for st in &stars {
            sum[0] += st.pos[0] as f64;
            sum[1] += st.pos[1] as f64;
            sum[2] += st.pos[2] as f64;
        }
        let k = stars.len() as f64;
        aggs[0].centroid = [
            (sum[0] / k) as f32,
            (sum[1] / k) as f32,
            (sum[2] / k) as f32,
        ];
    }

    Ok(Some(RegionTile {
        depth,
        node_code: code,
        anchor,
        stars,
        aggs,
        links,
        names,
    }))
}

// ---------------------------------------------------------------------------
// /api/repo/{id}
// ---------------------------------------------------------------------------

#[derive(Default, Deserialize)]
struct RepoQuery {
    /// Demande un rafraîchissement GitHub REST si le snapshot dépasse 15 min.
    #[serde(default)]
    live: bool,
}

async fn repo_detail(
    State(st): State<AppState>,
    Path(id): Path<u64>,
    Query(query): Query<RepoQuery>,
) -> Result<Json<RepoDetail>, StatusCode> {
    if query.live {
        let fetched_at: Option<chrono::DateTime<chrono::Utc>> =
            sqlx::query_scalar("SELECT fetched_at FROM repos WHERE id = $1")
                .bind(id as i64)
                .fetch_optional(&st.pool)
                .await
                .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        let stale = fetched_at
            .map(|observed| chrono::Utc::now() - observed > chrono::Duration::minutes(15))
            .unwrap_or(true);
        if stale {
            // Un échec réseau/rate-limit ne détruit jamais le dernier snapshot
            // fiable : la réponse le servira avec `is_fresh=false`.
            if let Err(error) = fetch::refresh_repo_by_id(&st.pool, id, st.token.clone()).await {
                tracing::warn!(
                    repo_id = id,
                    "rafraîchissement GitHub impossible: {error:#}"
                );
            }
        }
    }
    let r = sqlx::query(
        r#"SELECT id, name_with_owner, owner, owner_avatar, description, language, stars, forks, open_issues,
                  watchers, created_at, last_push_at, gh_updated_at, topics, homepage, license, activity_score,
                  stars_gained_24h, stars_gained_7d, stars_gained_30d, pos, community_id, cluster_id,
                  readme_excerpt, html_url, fetched_at
           FROM repos WHERE id = $1"#,
    )
    .bind(id as i64)
    .fetch_optional(&st.pool)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
    .ok_or(StatusCode::NOT_FOUND)?;
    let topics: serde_json::Value = r.get("topics");
    let topics: Vec<String> = serde_json::from_value(topics).unwrap_or_default();
    let pos: Option<Vec<f64>> = r.get("pos");
    let pos = pos.and_then(|p| p.try_into().ok()).unwrap_or([0.0; 3]);
    let lang: Option<String> = r.get("language");
    let observed_at: chrono::DateTime<chrono::Utc> = r.get("fetched_at");
    let is_fresh = chrono::Utc::now() - observed_at <= chrono::Duration::minutes(15);
    let lang_color = lang.as_deref().map(language_color);
    let _ = lang_color;

    // similaires (relations 'similar' + forks)
    let sim_rows = sqlx::query(
        r#"SELECT r2.id, r2.name_with_owner, r2.stars, r2.language, rel.weight, r2.pos
           FROM relations rel JOIN repos r2 ON r2.id = CASE WHEN rel.a = $1 THEN rel.b ELSE rel.a END
           WHERE (rel.a = $1 OR rel.b = $1) AND rel.kind = 'similar' AND r2.pos IS NOT NULL
           ORDER BY rel.weight DESC LIMIT 12"#,
    )
    .bind(id as i64)
    .fetch_all(&st.pool)
    .await
    .unwrap_or_default();
    let similar = sim_rows
        .iter()
        .map(|s| SimilarRepo {
            id: s.get::<i64, _>("id") as u64,
            name: s.get("name_with_owner"),
            stars: s.get::<i32, _>("stars") as u64,
            language: s.get("language"),
            score: s.get("weight"),
            pos: s
                .get::<Option<Vec<f64>>, _>("pos")
                .and_then(|p| p.try_into().ok())
                .unwrap_or([0.0; 3]),
        })
        .collect();
    let rel_rows = sqlx::query(
        r#"SELECT r2.id, r2.name_with_owner, rel.kind, rel.weight, r2.pos
           FROM relations rel JOIN repos r2 ON r2.id = CASE WHEN rel.a = $1 THEN rel.b ELSE rel.a END
           WHERE (rel.a = $1 OR rel.b = $1) AND rel.kind <> 'similar' AND r2.pos IS NOT NULL
           ORDER BY rel.weight DESC LIMIT 24"#,
    )
    .bind(id as i64)
    .fetch_all(&st.pool)
    .await
    .unwrap_or_default();
    let kind_of = |k: &str| match k {
        "fork_of" => RelationKind::ForkOf,
        "depends_on" => RelationKind::Dependency,
        "same_owner" => RelationKind::SameOwner,
        "common_contributors" => RelationKind::ContributorOverlap,
        _ => RelationKind::Similar,
    };
    let relations = rel_rows
        .iter()
        .map(|s| RepoRelation {
            id: s.get::<i64, _>("id") as u64,
            name: s.get("name_with_owner"),
            kind: kind_of(s.get::<&str, _>("kind")),
            weight: s.get("weight"),
            pos: s
                .get::<Option<Vec<f64>>, _>("pos")
                .and_then(|p| p.try_into().ok())
                .unwrap_or([0.0; 3]),
        })
        .collect();

    // couverture réelle : les fenêtres non couvertes deviennent None
    // (le front affiche « non couvert », jamais 0 comme une valeur réelle)
    let coverage = data_coverage(&st.pool).await;
    let gate = |covered: bool, v: Option<i32>| if covered { v.map(|v| v as i64) } else { None };

    // Croissance NETTE des stars depuis les snapshots de compteurs GitHub :
    // signée (peut être négative). HONNÊTETÉ (audit P1) : les deux snapshots
    // utilisés doivent encadrer la fenêtre de manière CRÉDIBLE —
    // l'observation la plus récente doit être FRAÎCHE (< 25 h, sinon la
    // mesure porte sur un repo probablement renommé/archivé/spam), et
    // l'intervalle RÉEL entre les deux observations est renvoyé séparément :
    // l'interface affiche « sur Xh » au lieu de mentir « sur 7 jours ».
    let snap = sqlx::query(
        r#"SELECT
             (SELECT stars FROM repo_snapshots WHERE repo_id = $1 ORDER BY observed_at DESC LIMIT 1) AS latest,
             (SELECT observed_at FROM repo_snapshots WHERE repo_id = $1 ORDER BY observed_at DESC LIMIT 1) AS latest_at,
             (SELECT stars FROM repo_snapshots WHERE repo_id = $1 AND observed_at > now() - interval '7 days'
                ORDER BY observed_at ASC LIMIT 1) AS week_start,
             (SELECT observed_at FROM repo_snapshots WHERE repo_id = $1 AND observed_at > now() - interval '7 days'
                ORDER BY observed_at ASC LIMIT 1) AS week_start_at,
             (SELECT count(*)::bigint FROM repo_snapshots WHERE repo_id = $1 AND observed_at > now() - interval '7 days') AS n
           "#,
    )
    .bind(id as i64)
    .fetch_optional(&st.pool)
    .await
    .ok()
    .flatten();
    // Extraire les données des snapshots UNE FOIS : deux Fetures (croissance
    // signée + fenêtre réelle) partagent la même observation.
    let (latest_stars, latest_at, week_start_stars, week_start_at_window, n_snaps) = snap
        .map(|s| {
            (
                s.get::<Option<i32>, _>("latest"),
                s.get::<Option<chrono::DateTime<chrono::Utc>>, _>("latest_at"),
                s.get::<Option<i32>, _>("week_start"),
                s.get::<Option<chrono::DateTime<chrono::Utc>>, _>("week_start_at"),
                s.get::<i64, _>("n"),
            )
        })
        .unwrap_or((None, None, None, None, 0));
    let net_growth_7d: Option<i64> = {
        // fraîcheur de la dernière observation : sinon ce n'est pas une
        // mesure « sur la fenêtre » mais un relevé mort
        let fresh = latest_at
            .map(|t| (chrono::Utc::now() - t).num_hours() <= 25)
            .unwrap_or(false);
        if n_snaps >= 2 && fresh {
            match (latest_stars, week_start_stars) {
                (Some(a), Some(b)) => Some(a as i64 - b as i64), // SIGNÉ : peut être négatif
                _ => None,
            }
        } else {
            None // un seul snapshot ou relevé périmé : aucune évolution mesurable
        }
    };
    let net_growth_window_h: Option<i64> = match (latest_at, week_start_at_window) {
        (Some(a), Some(b)) if a > b => Some((a - b).num_hours()),
        _ => None,
    };

    Ok(Json(RepoDetail {
        id,
        name: r.get("name_with_owner"),
        description: r.get("description"),
        owner: r.get("owner"),
        owner_avatar: r.get("owner_avatar"),
        language: lang.clone(),
        stars: r.get::<i32, _>("stars") as u64,
        forks: r.get::<i32, _>("forks") as u32,
        open_issues: r.get::<i32, _>("open_issues") as u32,
        watchers: r.get::<i32, _>("watchers") as u32,
        created_at: r
            .get::<Option<chrono::DateTime<chrono::Utc>>, _>("created_at")
            .map(|d| d.to_rfc3339()),
        last_push_at: r
            .get::<Option<chrono::DateTime<chrono::Utc>>, _>("last_push_at")
            .map(|d| d.to_rfc3339()),
        updated_at: r
            .get::<Option<chrono::DateTime<chrono::Utc>>, _>("gh_updated_at")
            .map(|d| d.to_rfc3339()),
        observed_at: observed_at.to_rfc3339(),
        is_fresh,
        source: "GitHub REST API (snapshot observé)".into(),
        topics,
        homepage: r.get("homepage"),
        license: r.get("license"),
        growth_24h: gate(
            coverage.covered_24h,
            r.get::<Option<i32>, _>("stars_gained_24h"),
        ),
        growth_7d: gate(
            coverage.covered_7d,
            r.get::<Option<i32>, _>("stars_gained_7d"),
        ),
        growth_30d: gate(
            coverage.covered_30d,
            r.get::<Option<i32>, _>("stars_gained_30d"),
        ),
        net_growth_7d,
        net_growth_window_h,
        data_coverage: coverage,
        activity_score: r.get::<Option<f64>, _>("activity_score").map(|v| v as f32),
        pos,
        community: r.get::<Option<i32>, _>("community_id").map(|v| v as u32),
        cluster: r.get::<Option<i32>, _>("cluster_id").map(|v| v as u32),
        similar,
        relations,
        readme_excerpt: r.get("readme_excerpt"),
        html_url: r.get("html_url"),
    }))
}

/// Historique RÉEL des compteurs GitHub (snapshots horaires observés via
/// l'API REST pendant l'enrichissement) : jamais interpolé ni inventé.
/// Un repo sans snapshot renvoie une liste vide (le front affiche
/// « historique indisponible », pas un graphique plat à zéro).
#[derive(serde::Serialize)]
struct SnapPoint {
    at: String,
    stars: i64,
    forks: i64,
}

async fn repo_history(
    State(st): State<AppState>,
    Path(id): Path<u64>,
) -> Result<Json<Vec<SnapPoint>>, StatusCode> {
    let rows = sqlx::query(
        "SELECT observed_at, stars, forks FROM repo_snapshots WHERE repo_id = $1 ORDER BY observed_at ASC LIMIT 720",
    )
    .bind(id as i64)
    .fetch_all(&st.pool)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(
        rows.iter()
            .map(|r| SnapPoint {
                at: r
                    .get::<chrono::DateTime<chrono::Utc>, _>("observed_at")
                    .to_rfc3339(),
                stars: r.get::<i32, _>("stars") as i64,
                forks: r.get::<i32, _>("forks") as i64,
            })
            .collect(),
    ))
}

// ---------------------------------------------------------------------------
// /api/search
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct SearchQuery {
    q: String,
    #[serde(default = "default_limit")]
    limit: u32,
}
fn default_limit() -> u32 {
    12
}

async fn search(
    State(st): State<AppState>,
    Query(q): Query<SearchQuery>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let pattern = format!("%{}%", q.q.trim());
    let rows = sqlx::query(
        r#"SELECT * FROM (
               SELECT id, name_with_owner, description, language, stars, pos,
                      similarity(name_with_owner, $1) AS sim
               FROM repos
               WHERE name_with_owner ILIKE $2 OR name_with_owner % $1
           ) t
           ORDER BY (sim * 0.55 + LEAST(LN(stars + 1) / LN(10000000.0), 1.0) * 0.45) DESC
           LIMIT $3"#,
    )
    .bind(q.q.trim())
    .bind(&pattern)
    .bind(q.limit.min(50) as i64)
    .fetch_all(&st.pool)
    .await
    .map_err(|e| {
        tracing::error!("search query failed: {e:#}");
        StatusCode::INTERNAL_SERVER_ERROR
    })?;
    let hits: Vec<SearchHit> = rows
        .iter()
        .map(|r| SearchHit {
            id: r.get::<i64, _>("id") as u64,
            name: r.get("name_with_owner"),
            description: r.get("description"),
            stars: r.get::<i32, _>("stars") as u64,
            language: r.get("language"),
            pos: r
                .get::<Option<Vec<f64>>, _>("pos")
                .and_then(|p| p.try_into().ok())
                .unwrap_or([0.0; 3]),
            score: r.get::<Option<f32>, _>("sim").unwrap_or(0.0),
        })
        .collect();
    Ok(Json(serde_json::json!({ "hits": hits })))
}

// ---------------------------------------------------------------------------
// /api/fetch — récupération à la demande
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct FetchQuery {
    repo: String,
}

async fn fetch_repo(
    State(st): State<AppState>,
    Query(q): Query<FetchQuery>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let repo = q.repo.trim();
    if !fetch::valid_full_name(repo) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let q = FetchQuery { repo: repo.to_owned() };
    match fetch::fetch_on_demand(&st.pool, &q.repo, st.token.clone()).await {
        Ok(Some(hit)) => Ok(Json(serde_json::json!({
            "hit": SearchHit {
                id: hit.id,
                name: hit.full_name.clone(),
                description: hit.description.clone(),
                stars: hit.stars,
                language: hit.language.clone(),
                pos: [0.0; 3],
                score: 1.0,
            }
        }))),
        Ok(None) => Ok(Json(serde_json::json!({ "hit": null }))),
        Err(e) => {
            tracing::error!("fetch {}: {e:#}", q.repo);
            Err(StatusCode::BAD_GATEWAY)
        }
    }
}
