//! Récupération à la demande d'un repository via l'API GitHub (rate-limitée).

use anyhow::{Context, Result};
use sqlx::PgPool;

pub struct OnDemandHit {
    pub id: u64,
    pub full_name: String,
    pub description: Option<String>,
    pub language: Option<String>,
    pub stars: u64,
    pub url: String,
}

/// Cherche `owner/repo` via l'API search, persiste le minimum en base.
pub async fn fetch_on_demand(pool: &PgPool, owner_repo: &str, token: Option<String>) -> Result<Option<OnDemandHit>> {
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert("User-Agent", "github-universe/0.1".parse().unwrap());
    headers.insert("Accept", "application/vnd.github+json".parse().unwrap());
    if let Some(t) = &token {
        headers.insert("Authorization", format!("Bearer {t}").parse().unwrap());
    }
    let http = reqwest::Client::builder().default_headers(headers).timeout(std::time::Duration::from_secs(20)).build()?;
    let url = format!("https://api.github.com/search/repositories?q={owner_repo}+in:full_name&per_page=5");
    let resp = http.get(&url).send().await.context("search API")?;
    if resp.status() != 200 {
        anyhow::bail!("search API -> {}", resp.status());
    }
    #[derive(serde::Deserialize)]
    struct Sr {
        items: Vec<serde_json::Value>,
    }
    let sr: Sr = resp.json().await?;
    let hit = sr.items.into_iter().find(|i| {
        i.get("full_name").and_then(|v| v.as_str()).map(|n| n.eq_ignore_ascii_case(owner_repo)).unwrap_or(false)
    });
    let Some(v) = hit else { return Ok(None) };
    let id = v.get("id").and_then(|x| x.as_u64()).context("id")?;
    let full_name = v.get("full_name").and_then(|x| x.as_str()).unwrap_or(owner_repo).to_string();
    let hit = OnDemandHit {
        id,
        description: v.get("description").and_then(|x| x.as_str()).map(|s| s.to_string()),
        language: v.get("language").and_then(|x| x.as_str()).map(|s| s.to_string()),
        stars: v.get("stargazers_count").and_then(|x| x.as_u64()).unwrap_or(0),
        url: v.get("html_url").and_then(|x| x.as_str()).unwrap_or("").to_string(),
        full_name: full_name.clone(),
    };
    let (owner, name) = full_name.split_once('/').unwrap_or((full_name.as_str(), ""));
    sqlx::query(
        "INSERT INTO repos (id, name_with_owner, owner, name, html_url, description, language, stars, fetched_at)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8, now())
         ON CONFLICT (id) DO UPDATE SET name_with_owner = EXCLUDED.name_with_owner, fetched_at = now()",
    )
    .bind(hit.id as i64)
    .bind(&full_name)
    .bind(owner)
    .bind(name)
    .bind(&hit.url)
    .bind(&hit.description)
    .bind(&hit.language)
    .bind(hit.stars as i64)
    .execute(pool)
    .await?;
    Ok(Some(hit))
}
