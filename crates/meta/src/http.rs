//! Shared HTTP layer: per-service rate limiting and concurrency caps, retry with backoff
//! (429 / 5xx / transport errors, honouring `Retry-After`), and the on-disk response cache.

use crate::cache::DiskCache;
use crate::text::encode_path;
use crate::{Error, Result};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Mutex, Semaphore};
use tokio::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Service {
    Crossref,
    OpenAlex,
    Arxiv,
    Biorxiv,
    Idconv,
}

impl Service {
    pub fn name(self) -> &'static str {
        match self {
            Service::Crossref => "crossref",
            Service::OpenAlex => "openalex",
            Service::Arxiv => "arxiv",
            Service::Biorxiv => "biorxiv",
            Service::Idconv => "ncbi-idconv",
        }
    }
}

/// Base URLs (overridable so tests can point at a local server).
#[derive(Debug, Clone)]
pub struct Endpoints {
    pub crossref: String,
    pub openalex: String,
    pub arxiv: String,
    pub biorxiv: String,
    pub idconv: String,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            crossref: "https://api.crossref.org".into(),
            openalex: "https://api.openalex.org".into(),
            arxiv: "https://export.arxiv.org/api/query".into(),
            biorxiv: "https://api.biorxiv.org".into(),
            // The legacy /pmc/utils/idconv/v1.0/ URL now 301-redirects here.
            idconv: "https://pmc.ncbi.nlm.nih.gov/tools/idconv/api/v1/articles/".into(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct MetaConfig {
    /// Directory for cached responses.
    pub cache_dir: PathBuf,
    /// Contact address for the Crossref / OpenAlex polite pools. `None` = public pool.
    pub mailto: Option<String>,
    pub cache_ttl: Duration,
    pub endpoints: Endpoints,
    /// Replace every service's minimum request interval (tests only).
    pub min_interval_override: Option<Duration>,
    /// First retry delay; doubles each attempt.
    pub backoff_base: Duration,
    pub max_attempts: u32,
}

impl MetaConfig {
    pub fn new(cache_dir: impl Into<PathBuf>) -> Self {
        Self {
            cache_dir: cache_dir.into(),
            mailto: None,
            cache_ttl: Duration::from_secs(90 * 24 * 3600),
            endpoints: Endpoints::default(),
            min_interval_override: None,
            backoff_base: Duration::from_secs(1),
            max_attempts: 5,
        }
    }

    pub fn with_mailto(mut self, mailto: Option<String>) -> Self {
        self.mailto = mailto.filter(|m| !m.trim().is_empty());
        self
    }
}

struct Limiter {
    interval: Duration,
    next: Mutex<Instant>,
    permits: Semaphore,
}

impl Limiter {
    fn new(interval: Duration, concurrency: usize) -> Self {
        Self {
            interval,
            next: Mutex::new(Instant::now()),
            permits: Semaphore::new(concurrency),
        }
    }

    /// Reserve the next start slot, then sleep until it.
    async fn wait_turn(&self) {
        let start = {
            let mut next = self.next.lock().await;
            let start = (*next).max(Instant::now());
            *next = start + self.interval;
            start
        };
        tokio::time::sleep_until(start).await;
    }
}

pub struct Http {
    client: reqwest::Client,
    cfg: MetaConfig,
    cache: DiskCache,
    crossref: Limiter,
    openalex: Limiter,
    arxiv: Limiter,
    biorxiv: Limiter,
    idconv: Limiter,
}

impl Http {
    pub fn new(cfg: MetaConfig) -> Result<Arc<Self>> {
        let ua = match &cfg.mailto {
            Some(m) => format!("paperca/0.1 (mailto:{m})"),
            None => "paperca/0.1".to_string(),
        };
        let client = reqwest::Client::builder()
            .user_agent(ua)
            .timeout(Duration::from_secs(30))
            .build()?;
        let iv = |d: Duration| cfg.min_interval_override.unwrap_or(d);
        let polite = cfg.mailto.is_some();
        Ok(Arc::new(Self {
            client,
            cache: DiskCache::new(cfg.cache_dir.clone(), cfg.cache_ttl),
            // Crossref: 10 rps polite / 5 rps public. OpenAlex: 8 rps. arXiv: 1 per 3 s.
            // bioRxiv: 2 rps. NCBI idconv: 3 rps.
            crossref: Limiter::new(iv(Duration::from_millis(if polite { 100 } else { 200 })), 3),
            openalex: Limiter::new(iv(Duration::from_millis(125)), 3),
            arxiv: Limiter::new(iv(Duration::from_secs(3)), 1),
            biorxiv: Limiter::new(iv(Duration::from_millis(500)), 2),
            idconv: Limiter::new(iv(Duration::from_millis(334)), 2),
            cfg,
        }))
    }

    pub fn config(&self) -> &MetaConfig {
        &self.cfg
    }

    fn limiter(&self, s: Service) -> &Limiter {
        match s {
            Service::Crossref => &self.crossref,
            Service::OpenAlex => &self.openalex,
            Service::Arxiv => &self.arxiv,
            Service::Biorxiv => &self.biorxiv,
            Service::Idconv => &self.idconv,
        }
    }

    /// GET `url`; `Ok(None)` on 404. Cached by URL (the `mailto` parameter is added after
    /// the cache lookup so it does not affect the key).
    pub async fn get(&self, service: Service, url: &str) -> Result<Option<String>> {
        if let Some(hit) = self.cache.get(url) {
            return Ok(hit);
        }
        let mut request_url = url.to_string();
        if let (Some(m), Service::Crossref | Service::OpenAlex) = (&self.cfg.mailto, service) {
            request_url.push(if url.contains('?') { '&' } else { '?' });
            request_url.push_str("mailto=");
            request_url.push_str(&encode_path(m).replace('/', "%2F"));
        }
        let body = self.fetch(service, &request_url).await?;
        if let Err(e) = self.cache.put(url, body.as_deref()) {
            tracing::warn!("cache write failed: {e}");
        }
        Ok(body)
    }

    async fn fetch(&self, service: Service, url: &str) -> Result<Option<String>> {
        let lim = self.limiter(service);
        let mut delay = self.cfg.backoff_base;
        let mut last: Option<Error> = None;
        for attempt in 0..self.cfg.max_attempts {
            let mut wait = delay;
            {
                let _permit = lim.permits.acquire().await.expect("semaphore never closed");
                lim.wait_turn().await;
                match self.client.get(url).send().await {
                    Ok(resp) => {
                        let status = resp.status();
                        if status.is_success() {
                            return Ok(Some(resp.text().await?));
                        }
                        if status.as_u16() == 404 {
                            return Ok(None);
                        }
                        if status.as_u16() == 429 || status.is_server_error() {
                            if let Some(secs) = resp
                                .headers()
                                .get(reqwest::header::RETRY_AFTER)
                                .and_then(|v| v.to_str().ok())
                                .and_then(|v| v.trim().parse::<u64>().ok())
                            {
                                wait = Duration::from_secs(secs.min(120)).max(wait);
                            }
                            last = Some(Error::Status {
                                service: service.name(),
                                status: status.as_u16(),
                                url: url.to_string(),
                            });
                        } else {
                            return Err(Error::Status {
                                service: service.name(),
                                status: status.as_u16(),
                                url: url.to_string(),
                            });
                        }
                    }
                    Err(e) if e.is_timeout() || e.is_connect() || e.is_request() => {
                        last = Some(e.into());
                    }
                    Err(e) => return Err(e.into()),
                }
            }
            if attempt + 1 < self.cfg.max_attempts {
                tracing::debug!("{}: retrying in {:?}", service.name(), wait);
                tokio::time::sleep(wait).await;
                delay = (delay * 2).min(Duration::from_secs(60));
            }
        }
        Err(last.unwrap_or_else(|| Error::Other("request failed".into())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// Tiny server: answers each connection with the next canned response.
    async fn serve(responses: Vec<&'static str>) -> String {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move {
            for r in responses {
                let (mut s, _) = l.accept().await.unwrap();
                let mut buf = [0u8; 4096];
                let _ = s.read(&mut buf).await;
                s.write_all(r.as_bytes()).await.unwrap();
                let _ = s.shutdown().await;
            }
        });
        format!("http://{addr}")
    }

    fn cfg(name: &str) -> MetaConfig {
        let mut c = MetaConfig::new(
            std::env::temp_dir().join(format!("paperca-meta-http-{name}-{}", std::process::id())),
        );
        c.min_interval_override = Some(Duration::from_millis(1));
        c.backoff_base = Duration::from_millis(5);
        let _ = std::fs::remove_dir_all(&c.cache_dir);
        c
    }

    #[tokio::test]
    async fn retries_429_then_caches() {
        let base = serve(vec![
            "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 0\r\nContent-Length: 0\r\n\r\n",
            "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok",
        ])
        .await;
        let c = cfg("retry");
        let http = Http::new(c.clone()).unwrap();
        let url = format!("{base}/x");
        assert_eq!(
            http.get(Service::Crossref, &url).await.unwrap().as_deref(),
            Some("ok")
        );
        // Server is gone now; the second call must come from the cache.
        assert_eq!(
            http.get(Service::Crossref, &url).await.unwrap().as_deref(),
            Some("ok")
        );
        let _ = std::fs::remove_dir_all(c.cache_dir);
    }

    #[tokio::test]
    async fn not_found_is_none_and_cached() {
        let base = serve(vec!["HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n"]).await;
        let c = cfg("404");
        let http = Http::new(c.clone()).unwrap();
        let url = format!("{base}/missing");
        assert!(http.get(Service::OpenAlex, &url).await.unwrap().is_none());
        assert!(http.get(Service::OpenAlex, &url).await.unwrap().is_none());
        let _ = std::fs::remove_dir_all(c.cache_dir);
    }
}
