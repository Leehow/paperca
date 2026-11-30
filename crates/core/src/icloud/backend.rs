//! Everything that touches iCloud or Spotlight sits behind two small traits so the rest of the
//! feature is testable with temp files and fakes. Real implementations:
//!
//! * [`SystemBackend`]: `NSFileManager startDownloadingUbiquitousItem` to ask for the download
//!   (`brctl` has no `download` command on current macOS) and `stat` + `SF_DATALESS` to observe it.
//! * [`MdlsSpotlight`]: `mdls` reads the Spotlight index, never the file.

use std::path::Path;
use std::process::Command;

/// What `stat` says about a file right now. Never reads content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileState {
    /// Still an iCloud placeholder (`SF_DATALESS`).
    pub dataless: bool,
    pub size: u64,
}

pub trait IcloudBackend: Send + Sync {
    /// Ask the system to start downloading `path`. Returns once the request is accepted.
    fn start_download(&self, path: &Path) -> Result<(), String>;
    /// Observe the file without opening it. `Err` when it no longer exists.
    fn state(&self, path: &Path) -> Result<FileState, String>;
}

/// Spotlight metadata for one file.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpotMeta {
    pub title: Option<String>,
    pub authors: Option<Vec<String>>,
}

pub trait Spotlight: Send + Sync {
    fn metadata(&self, path: &Path) -> SpotMeta;
}

// ------------------------------------------------------------------ real implementations

#[derive(Debug, Default, Clone, Copy)]
pub struct SystemBackend;

impl IcloudBackend for SystemBackend {
    #[cfg(target_os = "macos")]
    fn start_download(&self, path: &Path) -> Result<(), String> {
        use objc2_foundation::{NSFileManager, NSString, NSURL};
        let p = path.to_str().ok_or("path is not valid UTF-8")?;
        let url = NSURL::fileURLWithPath(&NSString::from_str(p));
        let fm = NSFileManager::defaultManager();
        fm.startDownloadingUbiquitousItemAtURL_error(&url)
            .map_err(|e| e.localizedDescription().to_string())
    }

    #[cfg(not(target_os = "macos"))]
    fn start_download(&self, _: &Path) -> Result<(), String> {
        Err("iCloud downloads are only available on macOS".into())
    }

    fn state(&self, path: &Path) -> Result<FileState, String> {
        let m = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
        if !m.is_file() {
            return Err("not a regular file".into());
        }
        Ok(FileState {
            dataless: paperca_scan::is_dataless(&m),
            size: m.len(),
        })
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct MdlsSpotlight;

impl Spotlight for MdlsSpotlight {
    fn metadata(&self, path: &Path) -> SpotMeta {
        let out = Command::new("mdls")
            .args(["-plist", "-", "-name", "kMDItemTitle", "-name", "kMDItemAuthors"])
            .arg(path)
            .output();
        match out {
            Ok(o) if o.status.success() => parse_mdls_plist(&o.stdout),
            _ => SpotMeta::default(),
        }
    }
}

/// `mdls -plist -` output: a dict that simply omits attributes the file does not have.
pub fn parse_mdls_plist(bytes: &[u8]) -> SpotMeta {
    let Ok(v) = plist::Value::from_reader(std::io::Cursor::new(bytes)) else {
        return SpotMeta::default();
    };
    let Some(d) = v.as_dictionary() else {
        return SpotMeta::default();
    };
    let clean = |s: &str| Some(s.trim().to_string()).filter(|s| !s.is_empty());
    let title = d.get("kMDItemTitle").and_then(|t| t.as_string()).and_then(clean);
    let authors = d.get("kMDItemAuthors").and_then(|a| a.as_array()).map(|a| {
        a.iter()
            .filter_map(|x| x.as_string())
            .filter_map(clean)
            .collect::<Vec<_>>()
    });
    SpotMeta {
        title,
        authors: authors.filter(|a| !a.is_empty()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mdls_plist_with_title_and_authors() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>kMDItemAuthors</key><array><string>Ada Lovelace</string><string> </string></array>
<key>kMDItemTitle</key><string>On Engines</string>
</dict></plist>"#;
        let m = parse_mdls_plist(xml.as_bytes());
        assert_eq!(m.title.as_deref(), Some("On Engines"));
        assert_eq!(m.authors, Some(vec!["Ada Lovelace".to_string()]));
    }

    #[test]
    fn mdls_plist_without_attributes_and_garbage() {
        let xml = r#"<?xml version="1.0"?><plist version="1.0"><dict></dict></plist>"#;
        assert_eq!(parse_mdls_plist(xml.as_bytes()), SpotMeta::default());
        assert_eq!(parse_mdls_plist(b"not a plist"), SpotMeta::default());
    }

    #[test]
    fn system_state_reports_plain_files_as_local() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.pdf");
        std::fs::write(&p, b"12345").unwrap();
        let st = SystemBackend.state(&p).unwrap();
        assert_eq!(st, FileState { dataless: false, size: 5 });
        assert!(SystemBackend.state(&dir.path().join("none.pdf")).is_err());
    }

    #[test]
    fn real_mdls_on_a_plain_temp_file_does_not_fail() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("b.txt");
        std::fs::write(&p, b"x").unwrap();
        // May or may not have Spotlight attributes; must simply return.
        let _ = MdlsSpotlight.metadata(&p);
    }
}
