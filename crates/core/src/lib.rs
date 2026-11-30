//! paperca-core: the application service shared by the desktop app and the CLI.
//!
//! It owns the `Store` and the LLM `Client`, and wires the `.env` key file, model roles
//! and the `llm_calls` ledger together so both front ends behave identically.
//! API keys never leave this crate except as `Secret` handed to `paperca-llm`.

mod chooser_judge;
mod custom_providers;
pub mod bridge;
mod classify;
mod extract;
mod fields;
pub mod figures;
mod filing;
mod find;
mod front;
mod graph;
pub mod import;
pub mod online;
pub mod storage;
pub mod webpage;
pub use graph::query::{Concept, GraphEdge, GraphNode, Subgraph, Topic, WorkGraph};
mod organize;
pub(crate) mod vectors;
mod gateway;
mod icloud;
mod judge;
mod library;
mod ocr;
mod pipeline;
mod translate;

pub use library::{
    AuthorDto, DupGroup, FileDto, FileVerdict, Library, LibraryStats, Page, ProvenanceDto, SearchHit, UnresolvedPdf,
    WorkDetail, WorkSort, WorkSummary,
};
pub use paperca_store::UnresolvedGroup;
pub use icloud::{
    DownloadOptions, FileState, IcloudBackend, IcloudFailure, IcloudItem, IcloudListing, IcloudProgress,
    IcloudResolved, IcloudSummary, IcloudVerdict, MdlsSpotlight, MetadataLookup, NameParts, Recovery, SpotMeta, Spotlight, SystemBackend,
    library_name,
};
pub use chooser_judge::{ChooserJudge, install_local_judge, shutdown_local_judge};
pub use classify::name_identifiers;
pub use extract::{
    ABSTRACT_GROUNDED, ExtractItem, ExtractModel, ExtractOptions, ExtractReport, LLM_NOT_PAPER_P, NAME_GROUNDED,
    TEXT_CAP_CHARS, TITLE_GROUNDED, TitleLookup, UNSURE_MIN_P,
};
pub use fields::WorkField;
pub use find::{FindResult, FoundPaper, MAX_IMAGE_BYTES};
pub use organize::{FolderChoice, OrganizeFolder, OrganizeAction, OrganizeFailure, OrganizeItem, OrganizePlan, OrganizeResult, OrganizedMove};
pub use judge::{DOC_SUPPLEMENT, DocTypeAnswer, ListingInfo, NullJudge, PaperJudge, Verdict};
pub use ocr::{FULLTEXT_OCR_PAGES, HEAD_PAGES, ocr_engine, set_ocr_engine};
pub use pipeline::{Progress, Report, RunOptions, Stage};
pub use translate::{MAX_TRANSLATE_CHARS, PURPOSE_TRANSLATE};

pub use custom_providers::{CustomProviderInfo, CustomProviderInput};
use gateway::{Gateway, Ledger};
use paperca_llm::{ChatEvent, ChatRequest, Client, Message, ModelInfo, Registry, Secret, SecretFile};
use paperca_store::{InboxMode, ModelChoice, Role, Store};
use serde::Serialize;
use std::collections::BTreeMap;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Store(#[from] paperca_store::Error),
    #[error("{0}")]
    Llm(#[from] paperca_llm::Error),
    #[error("{0}")]
    Msg(String),
}

pub type Result<T> = std::result::Result<T, Error>;

fn msg(s: impl Into<String>) -> Error {
    Error::Msg(s.into())
}

/// `$HOME` on macOS, the profile folder (`%USERPROFILE%`) on Windows.
pub fn home_dir() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"))
}

/// The user's Downloads folder (on Windows, wherever the known folder was moved to).
pub fn downloads_dir() -> PathBuf {
    dirs::download_dir().unwrap_or_else(|| home_dir().join("Downloads"))
}

/// `<OS data dir>/paperca/paperca.db`: `~/Library/Application Support/paperca/paperca.db` on
/// macOS, `%APPDATA%\paperca\paperca.db` on Windows.
pub fn default_db_path() -> PathBuf {
    dirs::data_dir().unwrap_or_else(home_dir).join("paperca").join("paperca.db")
}

pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Expand a leading `~` / `~/`.
pub fn expand_tilde(p: &str) -> PathBuf {
    let p = p.trim();
    if p == "~" {
        home_dir()
    } else if let Some(rest) = p.strip_prefix("~/") {
        home_dir().join(rest)
    } else {
        PathBuf::from(p)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ProviderInfo {
    pub id: String,
    pub name: String,
    pub key_hint: Option<String>,
    pub requires_key: bool,
    /// Added by the user (settings, 供应商), not built in.
    pub custom: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ModelEntry {
    pub id: String,
    pub context_window: Option<u64>,
}

impl From<ModelInfo> for ModelEntry {
    fn from(m: ModelInfo) -> Self {
        ModelEntry {
            id: m.id,
            context_window: m.context_window,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct TestResult {
    pub ok: bool,
    pub latency_ms: u64,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct OnboardingState {
    pub completed: bool,
    pub roles: BTreeMap<String, Option<ModelChoice>>,
    pub library_root: Option<String>,
    pub scan_roots: Vec<String>,
    pub inbox_mode: InboxMode,
    pub inbox_check_interval_minutes: u32,
    pub providers_with_saved_key: Vec<String>,
    pub home_dir: String,
}

/// The provider whose key enables semantic vectors.
pub const EMBED_PROVIDER: &str = "google";

pub struct Core {
    store: Store,
    library: Library,
    /// Provider client, `.env` keys and the `llm_calls` ledger (shared with the extract stage).
    gw: Arc<Gateway>,
}

impl Core {
    pub fn open(db_path: &Path) -> Result<Self> {
        if let Some(dir) = db_path.parent() {
            std::fs::create_dir_all(dir)
                .map_err(|e| msg(format!("create {}: {e}", dir.display())))?;
        }
        let keys = SecretFile::new(db_path.with_file_name(".env"));
        let data_dir = db_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let core = Self::with_store_in(Store::open(db_path)?, keys, data_dir);
        // Finish or roll back library copies a crash left half-done (journal rows `planned`).
        match core.library.recover_journal() {
            Ok(r) if r != Recovery::default() => tracing::info!("file journal recovery: {r:?}"),
            Ok(_) => {}
            Err(e) => tracing::warn!("file journal recovery failed: {e}"),
        }
        Ok(core)
    }

    /// In-memory stores (tests): the data directory is a scratch path under the temp dir.
    pub fn with_store(store: Store, keys: SecretFile) -> Self {
        let dir = std::env::temp_dir().join(format!("paperca-core-{}", std::process::id()));
        Self::with_store_in(store, keys, dir)
    }

    pub fn with_store_in(store: Store, keys: SecretFile, data_dir: PathBuf) -> Self {
        let registry = Registry::bundled().expect("bundled provider registry is valid");
        let gw = Arc::new(Gateway {
            store: store.clone(),
            client: Client::new(registry).with_app_version(env!("CARGO_PKG_VERSION")),
            keys,
        });
        let library = Library::new(store.clone(), data_dir);
        // The extract stage reads with the `bulk` role model (skipped while none is set up).
        library.set_extract_model(Arc::new(extract::BulkModel::new(gw.clone())));
        let core = Core { library, store, gw };
        if let Err(e) = core.refresh_custom_providers() {
            tracing::warn!("custom providers not loaded: {e}");
        }
        core.refresh_embedder();
        core
    }

    /// Semantic vectors come from Google's embedding API when a Google key is saved (DESIGN §8.2).
    fn refresh_embedder(&self) {
        let e = self.gw.keys.get(EMBED_PROVIDER).ok().flatten().map(|k| Arc::new(paperca_embed::Embedder::new(k.expose())));
        self.library.set_embedder(e);
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    /// Library queries, search index and the ingestion pipeline.
    pub fn library(&self) -> &Library {
        &self.library
    }

    pub fn providers(&self) -> Vec<ProviderInfo> {
        let reg = self.gw.client.registry();
        reg.providers()
            .iter()
            .map(|p| ProviderInfo {
                id: p.id.clone(),
                name: p.name.clone(),
                key_hint: p.key_hint.clone(),
                requires_key: p.requires_key,
                custom: reg.is_custom(&p.id),
            })
            .collect()
    }

    fn require_provider(&self, id: &str) -> Result<()> {
        self.gw.require_provider(id)
    }

    pub fn has_key(&self, provider_id: &str) -> Result<bool> {
        Ok(self.gw.keys.has(provider_id)?)
    }

    /// Store a key in the `.env` file; returns whether a key now exists.
    pub fn save_key(&self, provider_id: &str, key: &str) -> Result<bool> {
        self.require_provider(provider_id)?;
        let key = key.trim();
        if key.is_empty() {
            return Err(msg("key is empty"));
        }
        let key = Secret::new(key);
        self.gw.keys.set(provider_id, &key)?;
        if provider_id == EMBED_PROVIDER {
            self.refresh_embedder();
        }
        self.has_key(provider_id)
    }

    /// Remove a provider's or a search source's key from the `.env` file.
    pub fn delete_key(&self, id: &str) -> Result<()> {
        if !online::SEARCH_KEY_IDS.contains(&id) {
            self.require_provider(id)?;
        }
        self.gw.keys.delete(id)?;
        if id == EMBED_PROVIDER {
            self.refresh_embedder();
        }
        Ok(())
    }

    /// Store a literature search key (ids in [`online::SEARCH_KEY_IDS`]).
    pub fn save_search_key(&self, id: &str, key: &str) -> Result<()> {
        if !online::SEARCH_KEY_IDS.contains(&id) {
            return Err(msg(format!("unknown search source: {id}")));
        }
        let key = key.trim();
        if key.is_empty() {
            return Err(msg("key is empty"));
        }
        Ok(self.gw.keys.set(id, &Secret::new(key))?)
    }

    /// The search sources that have a saved key.
    pub fn saved_search_keys(&self) -> Vec<String> {
        online::SEARCH_KEY_IDS.iter().filter(|id| self.gw.keys.has(id).unwrap_or(false)).map(|s| s.to_string()).collect()
    }

    fn key_for(&self, provider_id: &str) -> Result<Option<Secret>> {
        self.gw.key_for(provider_id)
    }

    pub async fn list_models(&self, provider_id: &str) -> Result<Vec<ModelEntry>> {
        let key = self.key_for(provider_id)?;
        let mut models = self.gw.client.list_models(provider_id, key.as_ref()).await?;
        models.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(models.into_iter().map(Into::into).collect())
    }

    /// Minimal round trip; recorded in `llm_calls` with purpose `test_connection`.
    pub async fn test_connection(
        &self,
        provider_id: &str,
        model: &str,
        role: Option<Role>,
    ) -> Result<TestResult> {
        let key = self.key_for(provider_id)?;
        let start = Instant::now();
        let res = self
            .gw.client
            .test_connection(provider_id, key.as_ref(), model)
            .await;
        let latency_ms = start.elapsed().as_millis() as u64;
        let out = match res {
            Ok(t) if t.got_text => TestResult {
                ok: true,
                latency_ms,
                error: None,
            },
            Ok(_) => TestResult {
                ok: false,
                latency_ms,
                error: Some("the model returned no text".into()),
            },
            Err(e) => TestResult {
                ok: false,
                latency_ms,
                error: Some(e.to_string()),
            },
        };
        let l = Ledger {
            provider: provider_id,
            model,
            role,
            purpose: "test_connection",
        };
        self.gw.record(&l, latency_ms, None, out.error.clone());
        Ok(out)
    }

    pub fn set_model_role(&self, role: Role, provider_id: &str, model: &str) -> Result<()> {
        self.require_provider(provider_id)?;
        if model.trim().is_empty() {
            return Err(msg("model is empty"));
        }
        self.store.model_roles().set(
            role,
            &ModelChoice {
                provider_id: provider_id.to_string(),
                model: model.trim().to_string(),
            },
        )?;
        Ok(())
    }

    pub fn model_role(&self, role: Role) -> Result<Option<ModelChoice>> {
        Ok(self.store.model_roles().get(role)?)
    }

    pub fn set_library_settings(
        &self,
        library_root: &str,
        scan_roots: &[String],
        inbox_mode: InboxMode,
        interval_minutes: u32,
    ) -> Result<()> {
        if library_root.trim().is_empty() {
            return Err(msg("library folder is empty"));
        }
        let roots: Vec<PathBuf> = scan_roots
            .iter()
            .filter(|s| !s.trim().is_empty())
            .map(|s| expand_tilde(s))
            .collect();
        if roots.is_empty() {
            return Err(msg("at least one scan folder is required"));
        }
        let lib = self.store.library();
        lib.set_library_root(&expand_tilde(library_root))?;
        lib.set_scan_roots(&roots)?;
        lib.set_inbox_mode(inbox_mode)?;
        lib.set_inbox_check_interval_minutes(interval_minutes.clamp(5, 1440))?;
        Ok(())
    }

    /// The Downloads organizer's mode and how often it looks (5–1440 minutes).
    pub fn set_organize_settings(&self, mode: InboxMode, interval_minutes: u32) -> Result<()> {
        let lib = self.store.library();
        lib.set_inbox_mode(mode)?;
        lib.set_inbox_check_interval_minutes(interval_minutes.clamp(5, 1440))?;
        Ok(())
    }

    pub fn complete_onboarding(&self) -> Result<()> {
        if self.model_role(Role::Agent)?.is_none() {
            return Err(msg("choose a model for the agent role first"));
        }
        if self.store.library().library_root()?.is_none() {
            return Err(msg("choose a library folder first"));
        }
        self.store.library().mark_onboarding_completed()?;
        Ok(())
    }

    pub fn onboarding_state(&self) -> Result<OnboardingState> {
        let lib = self.store.library();
        let mut providers_with_saved_key = Vec::new();
        for p in self.gw.client.registry().providers() {
            if p.requires_key && self.gw.keys.has(&p.id).unwrap_or(false) {
                providers_with_saved_key.push(p.id.clone());
            }
        }
        let roles = self
            .store
            .model_roles()
            .all()?
            .into_iter()
            .map(|(r, c)| (r.as_str().to_string(), c))
            .collect();
        let path_str = |p: PathBuf| p.to_string_lossy().into_owned();
        Ok(OnboardingState {
            completed: lib.onboarding_completed()?,
            roles,
            library_root: lib.library_root()?.map(path_str),
            scan_roots: lib.scan_roots()?.into_iter().map(path_str).collect(),
            inbox_mode: lib.inbox_mode()?,
            inbox_check_interval_minutes: lib.inbox_check_interval_minutes()?,
            providers_with_saved_key,
            home_dir: path_str(home_dir()),
        })
    }

    /// The provider (display name) behind the model chosen for `role` and whether it takes
    /// image input; `None` when no model is chosen.
    pub fn role_image_input(&self, role: Role) -> Option<(String, paperca_llm::ImageInput)> {
        let choice = self.gw.store.model_roles().get(role).ok()??;
        let reg = self.gw.client.registry();
        let p = reg.get(&choice.provider_id)?;
        Some((format!("{} · {}", p.name, choice.model), p.image_input))
    }

    /// Stream one prompt to `provider/model`, calling `on_event` per event, and record the call.
    pub async fn chat(
        &self,
        provider_id: &str,
        model: &str,
        role: Option<Role>,
        purpose: &str,
        prompt: &str,
        mut on_event: impl FnMut(&ChatEvent),
    ) -> Result<()> {
        let req = ChatRequest::new(vec![Message::User(prompt.to_string())]);
        let l = Ledger {
            provider: provider_id,
            model,
            role,
            purpose,
        };
        self.gw.stream_recorded(&l, &req, |ev| {
            on_event(ev);
            ControlFlow::Continue(())
        })
        .await
    }

    /// Stream a whole `req` (history, tools) to the model chosen for `role`, calling
    /// `on_event` per event, and record the call in `llm_calls` with `purpose`.
    /// `on_event` returning `Break` stops reading the stream (cancellation); the call is
    /// then recorded as failed with error `cancelled` and `Ok(())` is returned.
    pub async fn chat_request(
        &self,
        role: Role,
        purpose: &str,
        req: &ChatRequest,
        on_event: impl FnMut(&ChatEvent) -> ControlFlow<()>,
    ) -> Result<()> {
        self.gw.chat_request(role, purpose, req, on_event).await
    }

    /// `chat` with the model chosen for `role`.
    pub async fn chat_with_role(
        &self,
        role: Role,
        purpose: &str,
        prompt: &str,
        on_event: impl FnMut(&ChatEvent),
    ) -> Result<()> {
        let choice = self
            .model_role(role)?
            .ok_or_else(|| msg(format!("no model chosen for role {}", role.as_str())))?;
        self.chat(&choice.provider_id, &choice.model, Some(role), purpose, prompt, on_event)
            .await
    }
}

#[cfg(test)]
mod tests {
    fn test_keys() -> paperca_llm::SecretFile {
        paperca_llm::SecretFile::new(std::env::temp_dir().join(format!("paperca-core-test-{}.env", std::process::id())))
    }

    use super::*;

    #[test]
    fn onboarding_defaults_and_settings_roundtrip() {
        let core = Core::with_store(Store::open_in_memory().unwrap(), test_keys());
        let s = core.onboarding_state().unwrap();
        assert!(!s.completed);
        assert_eq!(s.inbox_mode, InboxMode::Confirm);
        assert_eq!(s.inbox_check_interval_minutes, 60);
        assert!(s.roles["agent"].is_none() && s.roles.len() == 3);

        assert!(core.complete_onboarding().is_err());
        core.set_model_role(Role::Agent, "opencode-go", "m1").unwrap();
        core.set_library_settings("~/Papers", &["~".into()], InboxMode::Auto, 1)
            .unwrap();
        core.complete_onboarding().unwrap();

        let s = core.onboarding_state().unwrap();
        assert!(s.completed);
        assert_eq!(s.inbox_mode, InboxMode::Auto);
        assert_eq!(s.inbox_check_interval_minutes, 5);
        assert!(std::path::Path::new(&s.library_root.unwrap()).ends_with("Papers"));
        assert_eq!(s.roles["agent"].as_ref().unwrap().model, "m1");
        assert!(core.set_model_role(Role::Bulk, "nope", "m").is_err());
    }

    #[test]
    fn extract_uses_the_bulk_role_only_once_it_is_usable() {
        let env = std::env::temp_dir().join(format!("paperca-core-extract-{}.env", std::process::id()));
        let _ = std::fs::remove_file(&env);
        let core = Core::with_store(Store::open_in_memory().unwrap(), paperca_llm::SecretFile::new(&env));
        assert!(core.library().extract_version().is_none(), "no bulk model chosen");
        core.set_model_role(Role::Agent, "opencode-go", "big").unwrap();
        core.set_model_role(Role::Bulk, "opencode-go", "deepseek-v4.1-flash").unwrap();
        assert!(core.library().extract_version().is_none(), "no key saved yet");
        core.save_key("opencode-go", "sk-test-not-a-real-key").unwrap();
        assert_eq!(
            core.library().extract_version().as_deref(),
            Some("extract-v4/opencode-go/deepseek-v4.1-flash")
        );
        let _ = std::fs::remove_file(&env);
    }

    #[test]
    fn providers_listed() {
        let core = Core::with_store(Store::open_in_memory().unwrap(), test_keys());
        assert!(core.providers().iter().any(|p| p.id == "opencode-go" && p.requires_key));
    }
}
