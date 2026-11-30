//! On-disk response cache: one JSON file per URL, named by the SHA-256 of the URL.

use crate::Result;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Not-found answers are cached for a shorter time (records appear later).
const NOT_FOUND_TTL: Duration = Duration::from_secs(7 * 24 * 3600);

#[derive(Serialize, Deserialize)]
struct Entry {
    url: String,
    fetched_at: u64,
    /// 200 or 404.
    status: u16,
    body: String,
}

#[derive(Clone)]
pub struct DiskCache {
    dir: PathBuf,
    ttl: Duration,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl DiskCache {
    pub fn new(dir: PathBuf, ttl: Duration) -> Self {
        Self { dir, ttl }
    }

    fn path(&self, url: &str) -> PathBuf {
        let h = Sha256::digest(url.as_bytes());
        let hex: String = h.iter().map(|b| format!("{b:02x}")).collect();
        self.dir.join(format!("{hex}.json"))
    }

    /// `Some(Some(body))` = cached hit, `Some(None)` = cached 404, `None` = miss/expired.
    pub fn get(&self, url: &str) -> Option<Option<String>> {
        let raw = std::fs::read(self.path(url)).ok()?;
        let e: Entry = serde_json::from_slice(&raw).ok()?;
        let ttl = if e.status == 404 {
            NOT_FOUND_TTL
        } else {
            self.ttl
        };
        if now_secs().saturating_sub(e.fetched_at) > ttl.as_secs() || e.url != url {
            return None;
        }
        Some((e.status == 200).then_some(e.body))
    }

    pub fn put(&self, url: &str, body: Option<&str>) -> Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let e = Entry {
            url: url.to_string(),
            fetched_at: now_secs(),
            status: if body.is_some() { 200 } else { 404 },
            body: body.unwrap_or("").to_string(),
        };
        let path = self.path(url);
        let tmp = path.with_extension(format!("tmp{}", std::process::id()));
        std::fs::write(&tmp, serde_json::to_vec(&e)?)?;
        std::fs::rename(tmp, path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_expiry() {
        let dir = std::env::temp_dir().join(format!("paperca-meta-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let c = DiskCache::new(dir.clone(), Duration::from_secs(3600));
        assert!(c.get("u").is_none());
        c.put("u", Some("body")).unwrap();
        c.put("nf", None).unwrap();
        assert_eq!(c.get("u"), Some(Some("body".to_string())));
        assert_eq!(c.get("nf"), Some(None));
        let zero = DiskCache::new(dir.clone(), Duration::from_secs(0));
        std::thread::sleep(Duration::from_millis(1100));
        assert!(zero.get("u").is_none());
        let _ = std::fs::remove_dir_all(dir);
    }
}
