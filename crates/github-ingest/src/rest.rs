//! Client REST GitHub avec gestion des rate limits et jeton optionnel.

use anyhow::{Context, Result};
use serde::Deserialize;
use std::time::Duration;

pub struct GitHubClient {
    http: reqwest::Client,
    token: Option<String>,
    /// prochaine requête autorisée (rate limit search : 10/min sans token, 30/min avec)
    search_gate: std::time::Instant,
    core_remaining: u32,
    core_reset: std::time::Instant,
}

#[derive(Debug, Deserialize, Clone)]
pub struct RepoMeta {
    pub id: u64,
    pub name: String,
    pub full_name: String,
    pub owner_login: String,
    pub owner_avatar: Option<String>,
    pub description: Option<String>,
    pub language: Option<String>,
    pub topics: Vec<String>,
    pub stars: u64,
    pub forks: u32,
    pub open_issues: u32,
    pub watchers: u32,
    pub size_kb: u32,
    pub created_at: Option<String>,
    pub pushed_at: Option<String>,
    pub updated_at: Option<String>,
    pub homepage: Option<String>,
    pub license: Option<String>,
    pub html_url: String,
    pub is_fork: bool,
    pub parent_full_name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SearchResponse {
    total_count: u64,
    items: Vec<SearchItem>,
}

/// Page de résultats search : items mappés + total correspondant à la requête.
pub struct SearchPage {
    pub total_count: u64,
    pub items: Vec<SearchHitRaw>,
}

impl SearchItem {
    fn into_hit(self) -> SearchHitRaw {
        let owner_login = self
            .owner
            .get("login")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let owner_avatar = self
            .owner
            .get("avatar_url")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let license = self
            .license
            .as_ref()
            .and_then(|l| l.get("spdx_id"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        SearchHitRaw {
            id: self.id,
            full_name: self.full_name,
            description: self.description,
            language: self.language,
            stars: self.stargazers_count,
            url: self.html_url,
            topics: self.topics.unwrap_or_default(),
            forks: self.forks_count,
            open_issues: self.open_issues_count,
            watchers: self.watchers_count.unwrap_or(0),
            created_at: self.created_at,
            pushed_at: self.pushed_at,
            homepage: self.homepage.filter(|h| !h.is_empty()),
            license,
            is_fork: self.fork,
            owner_login,
            owner_avatar,
        }
    }
}

#[derive(Debug, Deserialize)]
struct SearchItem {
    id: u64,
    full_name: String,
    description: Option<String>,
    language: Option<String>,
    topics: Option<Vec<String>>,
    stargazers_count: u64,
    forks_count: u32,
    open_issues_count: u32,
    watchers_count: Option<u32>,
    created_at: Option<String>,
    pushed_at: Option<String>,
    homepage: Option<String>,
    license: Option<serde_json::Value>,
    html_url: String,
    fork: bool,
    owner: serde_json::Value,
}

#[derive(Debug, Clone)]
pub struct SearchHitRaw {
    pub id: u64,
    pub full_name: String,
    pub description: Option<String>,
    pub language: Option<String>,
    pub stars: u64,
    pub url: String,
    // champs search (présents sans appel core supplémentaire) :
    pub topics: Vec<String>,
    pub forks: u32,
    pub open_issues: u32,
    pub watchers: u32,
    pub created_at: Option<String>,
    pub pushed_at: Option<String>,
    pub homepage: Option<String>,
    pub license: Option<String>,
    pub is_fork: bool,
    pub owner_login: String,
    pub owner_avatar: Option<String>,
}

impl GitHubClient {
    pub fn new(token: Option<String>) -> Result<Self> {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("User-Agent", "github-universe/0.1".parse().unwrap());
        headers.insert("Accept", "application/vnd.github+json".parse().unwrap());
        if let Some(t) = &token {
            headers.insert("Authorization", format!("Bearer {t}").parse().unwrap());
        }
        let http = reqwest::Client::builder()
            .default_headers(headers)
            .timeout(Duration::from_secs(30))
            .build()?;
        let has_token = token.is_some();
        Ok(Self {
            http,
            token,
            search_gate: std::time::Instant::now(),
            core_remaining: if has_token { 5000 } else { 60 },
            core_reset: std::time::Instant::now() + Duration::from_secs(3600),
        })
    }

    fn search_delay(&self) -> Duration {
        if self.token.is_some() {
            Duration::from_secs(2)
        } else {
            Duration::from_secs(7)
        } // 10/min marge
    }

    async fn core_get<T: for<'de> Deserialize<'de>>(&mut self, url: &str) -> Result<Option<T>> {
        // rate limit core : 60/h sans token
        if self.core_remaining == 0 {
            let wait = self
                .core_reset
                .saturating_duration_since(std::time::Instant::now());
            if wait > Duration::ZERO {
                tracing::warn!("rate limit core atteint, attente {:?}", wait);
                tokio::time::sleep(wait).await;
            }
            self.core_remaining = if self.token.is_some() { 5000 } else { 60 };
            self.core_reset = std::time::Instant::now() + Duration::from_secs(3600);
        }
        let resp = self.http.get(url).send().await?;
        self.core_remaining = self.core_remaining.saturating_sub(1);
        match resp.status().as_u16() {
            200 => Ok(Some(resp.json::<T>().await?)),
            404 => Ok(None),
            403 | 429 => {
                let reset = resp
                    .headers()
                    .get("X-RateLimit-Reset")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.parse::<u64>().ok());
                let wait = reset
                    .map(|ts| {
                        let now = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap()
                            .as_secs();
                        Duration::from_secs(ts.saturating_sub(now) + 1)
                    })
                    .unwrap_or(Duration::from_secs(60));
                tracing::warn!("rate limit {url}, attente {:?}", wait);
                tokio::time::sleep(wait).await;
                self.core_remaining = 0;
                self.core_reset = std::time::Instant::now() + wait;
                anyhow::bail!("rate limited, réessaiera au prochain appel")
            }
            s => anyhow::bail!("GET {url} -> {s}"),
        }
    }

    /// Recherche générique paginée (API search) : query GitHub complète
    /// (`stars:1..49`, `language:rust pushed:>...`, etc.), tri et ordre.
    /// Respecte le gate (10/min sans jeton, 30/min avec) et attend 65 s sur
    /// 403/429 (Retry-After implicite) avant de réessayer.
    pub async fn search_repositories(
        &mut self,
        query: &str,
        sort: &str,
        order: &str,
        per_page: usize,
        page: u32,
    ) -> Result<SearchPage> {
        let url = format!(
            "https://api.github.com/search/repositories?q={query}&sort={sort}&order={order}&per_page={}&page={page}",
            per_page.min(100),
        );
        for _ in 0..3 {
            let gate_wait = self
                .search_gate
                .saturating_duration_since(std::time::Instant::now());
            if gate_wait > Duration::ZERO {
                tokio::time::sleep(gate_wait).await;
            }
            self.search_gate = std::time::Instant::now() + self.search_delay();
            let resp = self.http.get(&url).send().await?;
            let status = resp.status();
            // limite primaire (429) ou secondaire (403 abuse) : attente
            // honnête via Retry-After / minute de sécurité, avec extrait du
            // corps pour le diagnostic (aucune erreur avalée silencieusement)
            if status == reqwest::StatusCode::TOO_MANY_REQUESTS
                || status == reqwest::StatusCode::FORBIDDEN
            {
                let retry_after = resp
                    .headers()
                    .get("Retry-After")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.parse::<u64>().ok());
                let body = resp.text().await.unwrap_or_default();
                let message = body.chars().take(200).collect::<String>();
                let wait = Duration::from_secs(retry_after.unwrap_or(60).clamp(1, 300));
                tracing::warn!(
                    "search {status} (retry-after={retry_after:?}) attente {wait:?} — {message}"
                );
                tokio::time::sleep(wait).await;
                self.search_gate = std::time::Instant::now() + self.search_delay();
                continue;
            }
            let resp = resp.error_for_status().with_context(|| url.clone())?;
            let sr: SearchResponse = resp.json().await?;
            let items = sr.items.into_iter().map(SearchItem::into_hit).collect();
            return Ok(SearchPage {
                total_count: sr.total_count,
                items,
            });
        }
        anyhow::bail!("rate limit search persistant sur {query:?}");
    }

    /// Recherche les repos les plus étoilés (API search, max 1000 résultats).
    pub async fn search_top_by_stars(&mut self, max: usize) -> Result<Vec<SearchHitRaw>> {
        let mut out = Vec::new();
        let per_page = 100usize.min(max.max(1));
        let mut page = 1u32;
        while out.len() < max {
            let res = self
                .search_repositories("stars:%3E1000", "stars", "desc", per_page, page)
                .await?;
            if res.items.is_empty() {
                break;
            }
            out.extend(res.items);
            if out.len() >= res.total_count as usize || out.len() >= max || page >= 10 {
                break; // limite API search : 1000 résultats
            }
            page += 1;
        }
        out.truncate(max);
        Ok(out)
    }

    /// Métadonnées complètes d'un repo + extrait de README.
    pub async fn fetch_repo(&mut self, full_name: &str) -> Result<Option<RepoMeta>> {
        #[derive(Deserialize)]
        struct Raw {
            id: u64,
            name: String,
            full_name: String,
            description: Option<String>,
            language: Option<String>,
            topics: Option<Vec<String>>,
            stargazers_count: u64,
            forks_count: u32,
            open_issues_count: u32,
            subscribers_count: Option<u32>,
            size: u32,
            created_at: Option<String>,
            pushed_at: Option<String>,
            updated_at: Option<String>,
            homepage: Option<String>,
            license: Option<serde_json::Value>,
            html_url: String,
            fork: bool,
            parent: Option<Box<Raw>>,
            owner: serde_json::Value,
        }
        let url = format!("https://api.github.com/repos/{full_name}");
        let Some(raw) = self.core_get::<Raw>(&url).await? else {
            return Ok(None);
        };
        let owner_login = raw
            .owner
            .get("login")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let owner_avatar = raw
            .owner
            .get("avatar_url")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let license = raw
            .license
            .as_ref()
            .and_then(|l| l.get("spdx_id"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let meta = RepoMeta {
            id: raw.id,
            name: raw.name,
            full_name: raw.full_name,
            owner_login,
            owner_avatar,
            description: raw.description,
            language: raw.language,
            topics: raw.topics.unwrap_or_default(),
            stars: raw.stargazers_count,
            forks: raw.forks_count,
            open_issues: raw.open_issues_count,
            watchers: raw.subscribers_count.unwrap_or(0),
            size_kb: raw.size,
            created_at: raw.created_at,
            pushed_at: raw.pushed_at,
            updated_at: raw.updated_at,
            homepage: raw.homepage.filter(|s| !s.is_empty()),
            license,
            html_url: raw.html_url,
            is_fork: raw.fork,
            parent_full_name: raw.parent.as_ref().map(|p| p.full_name.clone()),
        };
        Ok(Some(meta))
    }

    /// Extrait de README (texte brut, tronqué) — requête core « budgétée » :
    /// décrémente la reserve core et s'arrête poliment sur 403/429
    /// (retourne None : l'appelant compte les non-réussites, aucune donnée
    /// inventée).
    pub async fn fetch_readme_excerpt(
        &mut self,
        full_name: &str,
        max_bytes: usize,
    ) -> Option<String> {
        if self.core_remaining == 0 {
            let wait = self
                .core_reset
                .saturating_duration_since(std::time::Instant::now());
            if wait > Duration::ZERO {
                tracing::warn!("rate limit core (README), attente {:?}", wait);
                tokio::time::sleep(wait).await;
            }
            self.core_remaining = if self.token.is_some() { 5000 } else { 60 };
            self.core_reset = std::time::Instant::now() + Duration::from_secs(3600);
        }
        let url = format!("https://api.github.com/repos/{full_name}/readme");
        let resp = self
            .http
            .get(&url)
            .header("Accept", "application/vnd.github.raw")
            .send()
            .await
            .ok()?;
        self.core_remaining = self.core_remaining.saturating_sub(1);
        if resp.status() == reqwest::StatusCode::TOO_MANY_REQUESTS
            || resp.status() == reqwest::StatusCode::FORBIDDEN
        {
            let reset = resp
                .headers()
                .get("X-RateLimit-Reset")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<u64>().ok());
            let wait = reset
                .map(|ts| {
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap()
                        .as_secs();
                    Duration::from_secs(ts.saturating_sub(now) + 1)
                })
                .unwrap_or(Duration::from_secs(60));
            tracing::warn!(
                "rate limit (README {full_name}), arrêt du budget : attente {:?} conseillée",
                wait
            );
            self.core_remaining = 0;
            self.core_reset = std::time::Instant::now() + wait;
            return None;
        }
        if resp.status() != 200 {
            return None;
        }
        let text = resp.text().await.ok()?;
        let mut s: String = text.chars().take(max_bytes).collect();
        if text.len() > max_bytes {
            s.push('…');
        }
        Some(s)
    }

    /// Recherche un repo par nom exact "owner/repo" (pour fetch à la demande).
    pub async fn lookup_repo(&mut self, owner_repo: &str) -> Result<Option<SearchHitRaw>> {
        let url = format!(
            "https://api.github.com/search/repositories?q={owner_repo}+in:full_name&per_page=5"
        );
        let gate_wait = self
            .search_gate
            .saturating_duration_since(std::time::Instant::now());
        if gate_wait > Duration::ZERO {
            tokio::time::sleep(gate_wait).await;
        }
        self.search_gate = std::time::Instant::now() + self.search_delay();
        let resp = self.http.get(&url).send().await?;
        if resp.status() != 200 {
            return Ok(None);
        }
        let sr: SearchResponse = resp.json().await?;
        Ok(sr
            .items
            .into_iter()
            .map(SearchItem::into_hit)
            .find(|i| i.full_name.eq_ignore_ascii_case(owner_repo)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_builds() {
        let c = GitHubClient::new(None).unwrap();
        assert!(c.core_remaining == 60);
        let c2 = GitHubClient::new(Some("x".into())).unwrap();
        assert!(c2.core_remaining == 5000);
    }
}
