//! API keys in a `.env` file (mode 0600) next to the database:
//! `~/Library/Application Support/paperca/.env` by default (`%APPDATA%\paperca\.env` on
//! Windows, where the profile folder's ACL already limits it to the user).
//!
//! One line per provider, `<PROVIDER_ID>_API_KEY=<key>`, e.g. `OPENCODE_GO_API_KEY=...`.
//! Lines the app does not own (comments, other variables) are kept as they are.

use crate::error::{Error, Result};
use std::fmt;
use std::fs;
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// A secret string. Debug/Display are redacted; use [`Secret::expose`] deliberately.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(s: impl Into<String>) -> Self {
        Secret(s.into())
    }
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

impl fmt::Display for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

/// `opencode-go` → `OPENCODE_GO_API_KEY`.
pub fn env_var_name(provider_id: &str) -> String {
    let id: String = provider_id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { '_' })
        .collect();
    format!("{id}_API_KEY")
}

/// The `.env` file holding provider keys.
#[derive(Debug, Clone)]
pub struct SecretFile {
    path: PathBuf,
}

impl SecretFile {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        SecretFile { path: path.into() }
    }

    /// `<OS data dir>/paperca/.env` (`~/Library/Application Support` on macOS).
    pub fn default_location() -> Result<Self> {
        let dir = dirs::data_dir().ok_or_else(|| Error::Secrets("no data directory".into()))?;
        Ok(Self::new(dir.join("paperca").join(".env")))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns `Ok(None)` when no key is stored for the provider.
    pub fn get(&self, provider_id: &str) -> Result<Option<Secret>> {
        let name = env_var_name(provider_id);
        Ok(self
            .read_lines()?
            .iter()
            .find_map(|line| parse_line(line).filter(|(k, _)| *k == name).map(|(_, v)| v))
            .filter(|v| !v.is_empty())
            .map(Secret::new))
    }

    pub fn has(&self, provider_id: &str) -> Result<bool> {
        Ok(self.get(provider_id)?.is_some())
    }

    pub fn set(&self, provider_id: &str, key: &Secret) -> Result<()> {
        let name = env_var_name(provider_id);
        let line = format!("{name}={}", key.expose());
        let mut lines = self.read_lines()?;
        match lines.iter().position(|l| parse_line(l).is_some_and(|(k, _)| k == name)) {
            Some(i) => lines[i] = line,
            None => lines.push(line),
        }
        self.write_lines(&lines)
    }

    /// Deleting a missing key is not an error.
    pub fn delete(&self, provider_id: &str) -> Result<()> {
        let name = env_var_name(provider_id);
        let mut lines = self.read_lines()?;
        let before = lines.len();
        lines.retain(|l| !parse_line(l).is_some_and(|(k, _)| k == name));
        if lines.len() == before {
            return Ok(());
        }
        self.write_lines(&lines)
    }

    fn read_lines(&self) -> Result<Vec<String>> {
        match fs::read_to_string(&self.path) {
            Ok(text) => Ok(text.lines().map(str::to_owned).collect()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(io_err(&self.path, e)),
        }
    }

    /// Write to a 0600 temp file, then rename over the real one.
    fn write_lines(&self, lines: &[String]) -> Result<()> {
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir).map_err(|e| io_err(dir, e))?;
        }
        let tmp = self.path.with_extension("tmp");
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        opts.mode(0o600);
        let mut f = opts.open(&tmp).map_err(|e| io_err(&tmp, e))?;
        let mut text = lines.join("\n");
        text.push('\n');
        f.write_all(text.as_bytes()).map_err(|e| io_err(&tmp, e))?;
        f.sync_all().map_err(|e| io_err(&tmp, e))?;
        #[cfg(unix)]
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600)).map_err(|e| io_err(&tmp, e))?;
        fs::rename(&tmp, &self.path).map_err(|e| io_err(&self.path, e))
    }
}

/// `KEY=value`, optional `export ` prefix and surrounding quotes; comments and blanks → None.
fn parse_line(line: &str) -> Option<(&str, String)> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let line = line.strip_prefix("export ").unwrap_or(line);
    let (k, v) = line.split_once('=')?;
    let v = v.trim();
    let v = v
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| v.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
        .unwrap_or(v);
    Some((k.trim(), v.to_string()))
}

fn io_err(path: &Path, e: std::io::Error) -> Error {
    Error::Secrets(format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_is_redacted() {
        let s = Secret::new("sk-supersecret");
        assert!(!format!("{s:?}").contains("supersecret"));
        assert!(!format!("{s}").contains("supersecret"));
        assert!(!format!("{:#?}", Some(&s)).contains("supersecret"));
        assert_eq!(s.expose(), "sk-supersecret");
    }

    #[test]
    fn env_names() {
        assert_eq!(env_var_name("opencode-go"), "OPENCODE_GO_API_KEY");
        assert_eq!(env_var_name("minimax-cn"), "MINIMAX_CN_API_KEY");
        assert_eq!(env_var_name("custom-0a1b2c3d"), "CUSTOM_0A1B2C3D_API_KEY");
    }

    #[test]
    fn roundtrip_keeps_foreign_lines_and_mode() {
        let dir = std::env::temp_dir().join(format!("paperca-secrets-{}", std::process::id()));
        let file = SecretFile::new(dir.join(".env"));
        fs::create_dir_all(&dir).unwrap();
        fs::write(file.path(), "# mine\nOTHER=1\nexport DEEPSEEK_API_KEY=\"sk-old\"\n").unwrap();

        assert_eq!(file.get("deepseek").unwrap().unwrap().expose(), "sk-old");
        assert!(!file.has("opencode-go").unwrap());

        file.set("deepseek", &Secret::new("sk-new")).unwrap();
        file.set("opencode-go", &Secret::new("oc_sk_x")).unwrap();
        assert_eq!(file.get("deepseek").unwrap().unwrap().expose(), "sk-new");
        assert_eq!(file.get("opencode-go").unwrap().unwrap().expose(), "oc_sk_x");

        let text = fs::read_to_string(file.path()).unwrap();
        assert!(text.contains("# mine") && text.contains("OTHER=1"));
        #[cfg(unix)]
        assert_eq!(fs::metadata(file.path()).unwrap().permissions().mode() & 0o777, 0o600);

        file.delete("deepseek").unwrap();
        file.delete("deepseek").unwrap();
        assert!(!file.has("deepseek").unwrap());
        fs::remove_dir_all(&dir).unwrap();
    }
}
