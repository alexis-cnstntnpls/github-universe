//! Récupération à la demande d'un repository via l'API GitHub (rate-limitée).

use anyhow::{Context, Result};
use sqlx::PgPool;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicI64, Ordering};

#[derive(serde::Deserialize)]
struct LiveOwner {
    login: String,
    avatar_url: Option<String>,
}

#[derive(serde::Deserialize)]
struct LiveRepo {
    id: u64,
    name: String,
    full_name: String,
    owner: LiveOwner,
    description: Option<String>,
    language: Option<String>,
    #[serde(default)]
    topics: Vec<String>,
    stargazers_count: u64,
    forks_count: u32,
    open_issues_count: u32,
    subscribers_count: Option<u32>,
    watchers_count: Option<u32>,
    size: Option<u32>,
    created_at: Option<String>,
    pushed_at: Option<String>,
    updated_at: Option<String>,
    homepage: Option<String>,
    license: Option<serde_json::Value>,
    html_url: String,
}

/// Client HTTP partagé (pool de connexions TLS réutilisé entre les requêtes).
fn github_http(token: Option<&str>) -> Result<&'static reqwest::Client> {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Ok(client);
    }
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert("User-Agent", "github-universe/0.1".parse().unwrap());
    headers.insert("Accept", "application/vnd.github+json".parse().unwrap());
    headers.insert("X-GitHub-Api-Version", "2022-11-28".parse().unwrap());
    if let Some(token) = token {
        headers.insert("Authorization", format!("Bearer {token}").parse()?);
    }
    let client = reqwest::Client::builder()
        .default_headers(headers)
        .timeout(std::time::Duration::from_secs(10))
        .build()?;
    Ok(CLIENT.get_or_init(|| client))
}

/// Quota REST « core » observé dans les en-têtes de GitHub. Tant qu'il est
/// épuisé, on n'appelle plus l'API : la fiche est servie depuis le dernier
/// snapshot (marqué non frais) au lieu de multiplier des requêtes vouées au 403.
static QUOTA_REMAINING: AtomicI64 = AtomicI64::new(-1); // -1 = inconnu
static QUOTA_RESET: AtomicI64 = AtomicI64::new(0); // epoch secondes

fn quota_exhausted() -> bool {
    QUOTA_REMAINING.load(Ordering::Relaxed) == 0
        && chrono::Utc::now().timestamp() < QUOTA_RESET.load(Ordering::Relaxed)
}

fn record_quota(headers: &reqwest::header::HeaderMap) {
    let num = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<i64>().ok())
    };
    if let (Some(remaining), Some(reset)) = (num("x-ratelimit-remaining"), num("x-ratelimit-reset"))
    {
        QUOTA_REMAINING.store(remaining, Ordering::Relaxed);
        QUOTA_RESET.store(reset, Ordering::Relaxed);
    }
}

/// Quota restant connu (`None` tant qu'aucun appel n'a eu lieu).
pub fn quota_remaining() -> Option<i64> {
    let v = QUOTA_REMAINING.load(Ordering::Relaxed);
    (v >= 0).then_some(v)
}

/// GET d'un repository GitHub. `Ok(None)` = 404 (supprimé, privé ou inexistant).
async fn get_repo(url: &str, token: Option<&str>) -> Result<Option<LiveRepo>> {
    if quota_exhausted() {
        anyhow::bail!("quota GitHub épuisé jusqu'au reset");
    }
    let response = github_http(token)?
        .get(url)
        .send()
        .await
        .context("GitHub repository API")?;
    record_quota(response.headers());
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    let response = response
        .error_for_status()
        .context("GitHub repository API status")?;
    Ok(Some(response.json().await.context("GitHub repository JSON")?))
}

fn parse_ts(value: Option<&str>) -> Option<chrono::DateTime<chrono::Utc>> {
    value
        .and_then(|v| chrono::DateTime::parse_from_rfc3339(v).ok())
        .map(|v| v.with_timezone(&chrono::Utc))
}

/// Écrit l'observation REST (upsert de la fiche + snapshot horaire) en une transaction.
async fn persist_live_repo(pool: &PgPool, repo: &LiveRepo) -> Result<()> {
    let license = repo
        .license
        .as_ref()
        .and_then(|value| value.get("spdx_id"))
        .and_then(|value| value.as_str())
        .filter(|value| *value != "NOASSERTION")
        .map(str::to_owned);
    let watchers = repo.subscribers_count.or(repo.watchers_count).unwrap_or(0);
    let topics = serde_json::to_value(&repo.topics)?;

    let mut tx = pool.begin().await?;
    sqlx::query(
        r#"INSERT INTO repos (id, name_with_owner, owner, name, owner_avatar, description, language,
             topics, stars, forks, open_issues, watchers, size_kb, created_at, last_push_at,
             gh_updated_at, homepage, license, html_url, fetched_at, enriched)
           VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19, now(), TRUE)
           ON CONFLICT (id) DO UPDATE SET
             name_with_owner=EXCLUDED.name_with_owner, owner=EXCLUDED.owner, name=EXCLUDED.name,
             owner_avatar=EXCLUDED.owner_avatar, description=EXCLUDED.description,
             language=EXCLUDED.language, topics=EXCLUDED.topics, stars=EXCLUDED.stars,
             forks=EXCLUDED.forks, open_issues=EXCLUDED.open_issues, watchers=EXCLUDED.watchers,
             size_kb=EXCLUDED.size_kb, created_at=EXCLUDED.created_at,
             last_push_at=EXCLUDED.last_push_at, gh_updated_at=EXCLUDED.gh_updated_at,
             homepage=EXCLUDED.homepage, license=EXCLUDED.license, html_url=EXCLUDED.html_url,
             fetched_at=now(), enriched=TRUE"#,
    )
    .bind(repo.id as i64)
    .bind(&repo.full_name)
    .bind(&repo.owner.login)
    .bind(&repo.name)
    .bind(&repo.owner.avatar_url)
    .bind(&repo.description)
    .bind(&repo.language)
    .bind(topics)
    .bind(repo.stargazers_count as i64)
    .bind(repo.forks_count as i32)
    .bind(repo.open_issues_count as i32)
    .bind(watchers as i32)
    .bind(repo.size.map(|value| value as i32))
    .bind(parse_ts(repo.created_at.as_deref()))
    .bind(parse_ts(repo.pushed_at.as_deref()))
    .bind(parse_ts(repo.updated_at.as_deref()))
    .bind(repo.homepage.as_deref().filter(|value| !value.is_empty()))
    .bind(license)
    .bind(&repo.html_url)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        r#"INSERT INTO repo_snapshots (repo_id, observed_at, stars, forks, open_issues)
           VALUES ($1, date_trunc('hour', now()), $2, $3, $4)
           ON CONFLICT (repo_id, observed_at) DO UPDATE SET
             stars=EXCLUDED.stars, forks=EXCLUDED.forks, open_issues=EXCLUDED.open_issues"#,
    )
    .bind(repo.id as i64)
    .bind(repo.stargazers_count as i32)
    .bind(repo.forks_count as i32)
    .bind(repo.open_issues_count as i32)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Rafraîchit un repo existant depuis son identifiant GitHub stable.
/// Le snapshot horaire permet ensuite une croissance nette, jamais estimée.
pub async fn refresh_repo_by_id(pool: &PgPool, id: u64, token: Option<String>) -> Result<bool> {
    let url = format!("https://api.github.com/repositories/{id}");
    let Some(repo) = get_repo(&url, token.as_deref()).await? else {
        return Ok(false);
    };
    persist_live_repo(pool, &repo).await?;
    Ok(true)
}

pub struct OnDemandHit {
    pub id: u64,
    pub full_name: String,
    pub description: Option<String>,
    pub language: Option<String>,
    pub stars: u64,
    pub url: String,
}

/// Valide un identifiant `owner/name` GitHub (caractères autorisés par GitHub).
pub fn valid_full_name(value: &str) -> bool {
    let Some((owner, name)) = value.split_once('/') else {
        return false;
    };
    let ok = |part: &str, max: usize| {
        !part.is_empty()
            && part.len() <= max
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            && part != "."
            && part != ".."
    };
    ok(owner, 39) && ok(name, 100)
}

/// Récupère `owner/repo` exactement (endpoint REST direct, pas la recherche
/// floue) et persiste la fiche complète + un snapshot.
pub async fn fetch_on_demand(
    pool: &PgPool,
    owner_repo: &str,
    token: Option<String>,
) -> Result<Option<OnDemandHit>> {
    anyhow::ensure!(valid_full_name(owner_repo), "nom de repository invalide");
    let url = format!("https://api.github.com/repos/{owner_repo}");
    let Some(repo) = get_repo(&url, token.as_deref()).await? else {
        return Ok(None);
    };
    persist_live_repo(pool, &repo).await?;
    Ok(Some(OnDemandHit {
        id: repo.id,
        full_name: repo.full_name,
        description: repo.description,
        language: repo.language,
        stars: repo.stargazers_count,
        url: repo.html_url,
    }))
}

#[cfg(test)]
mod tests {
    use super::valid_full_name;

    #[test]
    fn noms_de_repo_valides_et_invalides() {
        assert!(valid_full_name("rust-lang/rust"));
        assert!(valid_full_name("a_b/c.d-e"));
        assert!(!valid_full_name("rust"));
        assert!(!valid_full_name("a/b/c"));
        assert!(!valid_full_name("../x"));
        assert!(!valid_full_name("a b/c"));
        assert!(!valid_full_name("a/b?q=1"));
        assert!(!valid_full_name("/x"));
    }
}
