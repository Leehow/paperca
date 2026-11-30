//! The room this Mac holds on the relay: a random room id, the host token that proves the
//! room is ours when we reconnect, and the pair secret that goes into the link (after `#`,
//! so it never reaches a server log). Kept in `remote.json` next to the database, mode 0600.
//! The relay only ever sees the token and the secret's SHA-256.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::{Path, PathBuf};

pub const FILE: &str = "remote.json";

#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
pub struct Identity {
    /// Dial out at launch.
    pub enabled: bool,
    /// `https://paper.example.com` (no trailing slash).
    pub relay_origin: String,
    pub room_id: String,
    /// 64 hex.
    pub host_token: String,
    /// 64 hex; whoever has it can pair a browser.
    pub pair_secret: String,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn random_hex32() -> String {
    hex(&rand::random::<[u8; 32]>())
}

/// A version-4 UUID, lower case (the relay's room id format).
fn random_uuid() -> String {
    let mut b = rand::random::<[u8; 16]>();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h = hex(&b);
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

pub fn sha256_hex(s: &str) -> String {
    hex(&Sha256::digest(s.as_bytes()))
}

/// `https://host` → `https://host`, trailing slashes dropped. Only http(s) origins without a
/// path are accepted (the relay serves the page at `/`).
pub fn normalize_origin(raw: &str) -> Result<String, String> {
    let o = raw.trim().trim_end_matches('/');
    let rest = o
        .strip_prefix("https://")
        .or_else(|| o.strip_prefix("http://"))
        .ok_or_else(|| "中继地址要以 https:// 开头".to_string())?;
    if rest.is_empty() || rest.contains('/') || rest.contains('?') || rest.contains('#') || rest.contains('@') {
        return Err("中继地址只要域名（和端口），不要路径".into());
    }
    Ok(o.to_string())
}

impl Identity {
    pub fn new(relay_origin: String, enabled: bool) -> Self {
        Identity { enabled, relay_origin, room_id: random_uuid(), host_token: random_hex32(), pair_secret: random_hex32() }
    }

    /// The same origin and switch, a new room: every earlier link stops working.
    pub fn renewed(&self) -> Self {
        Identity::new(self.relay_origin.clone(), self.enabled)
    }

    pub fn pair_url(&self) -> String {
        format!("{}/pair/{}#{}", self.relay_origin, self.room_id, self.pair_secret)
    }

    /// `wss://host/relay/host` (or `ws://` for a plain-http test relay).
    pub fn host_ws_url(&self) -> String {
        let o = &self.relay_origin;
        let ws = if let Some(r) = o.strip_prefix("https://") { format!("wss://{r}") } else { format!("ws://{}", o.trim_start_matches("http://")) };
        format!("{ws}/relay/host")
    }

    pub fn hello(&self) -> serde_json::Value {
        serde_json::json!({
            "v": 2,
            "type": "hello",
            "roomID": self.room_id,
            "hostToken": self.host_token,
            "pairSecretHash": sha256_hex(&self.pair_secret),
        })
    }

    fn valid(&self) -> bool {
        let hex64 = |s: &str| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit());
        self.room_id.len() == 36 && hex64(&self.host_token) && hex64(&self.pair_secret) && normalize_origin(&self.relay_origin).is_ok()
    }
}

pub fn path(dir: &Path) -> PathBuf {
    dir.join(FILE)
}

/// `None` when there is no file yet (or it is unreadable: a new room is made then).
pub fn load(dir: &Path) -> Option<Identity> {
    let text = std::fs::read_to_string(path(dir)).ok()?;
    serde_json::from_str::<Identity>(&text).ok().filter(Identity::valid)
}

/// Write to a 0600 temp file, then rename over the real one.
pub fn save(dir: &Path, id: &Identity) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let target = path(dir);
    let tmp = target.with_extension("tmp");
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(&tmp)?;
    f.write_all(serde_json::to_string_pretty(id).map_err(std::io::Error::other)?.as_bytes())?;
    f.sync_all()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
    }
    std::fs::rename(&tmp, &target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_identity_is_valid_and_links_carry_the_secret_after_the_hash() {
        let id = Identity::new("https://paper.example.com".into(), true);
        assert!(id.valid());
        assert_eq!(&id.room_id[14..15], "4");
        let url = id.pair_url();
        assert!(url.starts_with("https://paper.example.com/pair/"));
        assert!(url.ends_with(&format!("#{}", id.pair_secret)));
        assert_eq!(id.host_ws_url(), "wss://paper.example.com/relay/host");
        assert_eq!(id.hello()["pairSecretHash"].as_str().unwrap(), sha256_hex(&id.pair_secret));
        assert_ne!(id.renewed().room_id, id.room_id);
    }

    #[test]
    fn origins_without_a_path_only() {
        assert_eq!(normalize_origin("https://a.b/").unwrap(), "https://a.b");
        assert_eq!(normalize_origin("http://localhost:8790").unwrap(), "http://localhost:8790");
        assert!(normalize_origin("a.b").is_err());
        assert!(normalize_origin("https://a.b/x").is_err());
        assert_eq!(Identity::new("http://localhost:8790".into(), true).host_ws_url(), "ws://localhost:8790/relay/host");
    }

    #[test]
    fn saved_file_is_private_and_reads_back() {
        let dir = std::env::temp_dir().join(format!("paperca-remote-{}", random_hex32()));
        let id = Identity::new("https://a.b".into(), false);
        save(&dir, &id).unwrap();
        assert_eq!(load(&dir), Some(id));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(path(&dir)).unwrap().permissions().mode() & 0o777, 0o600);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
