//! Onboarding flag and library-path settings used by the first-run wizard.

use crate::{Result, Store};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// How newly discovered PDFs in the inbox are handled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboxMode {
    /// Ask before importing (default).
    #[default]
    Confirm,
    /// Import automatically.
    Auto,
    /// Do not watch the inbox.
    Off,
}

pub const DEFAULT_INBOX_CHECK_INTERVAL_MINUTES: u32 = 60;

const K_ONBOARDING: &str = "onboarding_completed";
const K_LIBRARY_ROOT: &str = "library_root";
const K_SCAN_ROOTS: &str = "scan_roots";
const K_INBOX_MODE: &str = "inbox_mode";
const K_INBOX_INTERVAL: &str = "inbox_check_interval_minutes";

/// Typed accessors over library-related settings.
pub struct LibrarySettings<'a> {
    pub(crate) store: &'a Store,
}

impl LibrarySettings<'_> {
    pub fn onboarding_completed(&self) -> Result<bool> {
        Ok(self.store.settings().get(K_ONBOARDING)?.unwrap_or(false))
    }

    pub fn mark_onboarding_completed(&self) -> Result<()> {
        self.store.settings().set(K_ONBOARDING, &true)
    }

    pub fn library_root(&self) -> Result<Option<PathBuf>> {
        self.store.settings().get(K_LIBRARY_ROOT)
    }

    pub fn set_library_root(&self, p: &Path) -> Result<()> {
        self.store.settings().set(K_LIBRARY_ROOT, p)
    }

    pub fn scan_roots(&self) -> Result<Vec<PathBuf>> {
        Ok(self.store.settings().get(K_SCAN_ROOTS)?.unwrap_or_default())
    }

    pub fn set_scan_roots(&self, roots: &[PathBuf]) -> Result<()> {
        self.store.settings().set(K_SCAN_ROOTS, roots)
    }

    pub fn inbox_mode(&self) -> Result<InboxMode> {
        Ok(self.store.settings().get(K_INBOX_MODE)?.unwrap_or_default())
    }

    pub fn set_inbox_mode(&self, m: InboxMode) -> Result<()> {
        self.store.settings().set(K_INBOX_MODE, &m)
    }

    pub fn inbox_check_interval_minutes(&self) -> Result<u32> {
        Ok(self
            .store
            .settings()
            .get(K_INBOX_INTERVAL)?
            .unwrap_or(DEFAULT_INBOX_CHECK_INTERVAL_MINUTES))
    }

    pub fn set_inbox_check_interval_minutes(&self, m: u32) -> Result<()> {
        self.store.settings().set(K_INBOX_INTERVAL, &m)
    }
}
