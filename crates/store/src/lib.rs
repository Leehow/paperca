//! paperca-store: the only crate that writes SQL.
//!
//! `Store` is a cheap `Clone` handle (`Arc<Mutex<Connection>>`). The app is a
//! single-user desktop program with short queries, so one serialized WAL
//! connection is simpler and plenty fast; a pool can replace it later without
//! changing the repo APIs, which only go through `Store::with_conn`.

mod agent_sessions;
mod chooser_calls;
mod custom_providers;
mod embeddings;
mod error;
mod fields;
mod files;
mod graph;
mod icloud;
mod library;
mod llm_calls;
mod migrations;
mod moves;
mod pipeline;
mod roles;
mod settings;
mod translations;
mod works;

pub use chooser_calls::{ChooserCallRecord, ChooserCalls};
pub use custom_providers::{CustomProviderRow, CustomProviders};
pub use error::{Error, Result};
pub use files::{BlobRef, Blobs, Change, DupGroup, FileRecord, FileRole, Files, FoundFileRow};
pub use icloud::{BlobPaperInfo, Icloud, NamingMeta, PlaceholderRow, StoredVerdict};
pub use library::{DEFAULT_INBOX_CHECK_INTERVAL_MINUTES, InboxMode, LibrarySettings};
pub use llm_calls::{LlmCallRecord, LlmCalls, Usage};
pub use migrations::LATEST_VERSION;
pub use agent_sessions::{AgentSessions, SessionRow};
pub use fields::{FieldRow, FieldTask, Fields, SubfieldCount};
pub use graph::{CardTask, ConceptRow, EdgeRow, Graph, NewTopic, TopicRow};
pub use embeddings::{EmbedTask, Embeddings, StoredVector};
pub use moves::{MoveKind, MoveRow, Moves, WatchedFile};
pub use pipeline::{
    ClassifyRecord, ClassifyTask, ExtractOutcome, ExtractRecord, ExtractTask, FrontRecord, FrontTask, InspectRecord, InspectTask, LibraryCounts, MetaOutcome, OcrHead, OcrOutcome, OcrRecord, OcrTask, Pipeline, ResolveTask,
    UnresolvedGroup, UnresolvedRow, NameTask, UserFileState, USER_VERDICT_KIND,
};
pub use roles::{ModelChoice, ModelRoles, Role};
pub use settings::Settings;
pub use translations::{TranslationRow, Translations};
pub use works::{is_whole_book, BOOK_PART_TYPES, WHOLE_BOOK_TYPES,
    Author, FieldSource, ListQuery, Page, ProvenanceRow, SortKey, WorkAuthor, WorkBlob, WorkDetail,
    WorkFile, WorkMeta, WorkSummary, Works,
};

use rusqlite::Connection;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone)]
pub struct Store {
    conn: Arc<Mutex<Connection>>,
}

impl Store {
    /// Open (creating if needed) the database at `path`, then migrate.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::init(Connection::open(path)?)
    }

    /// Fresh private in-memory database (tests, previews).
    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> Result<Self> {
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.pragma_update(None, "foreign_keys", true)?;
        // Returns the resulting mode ("wal", or "memory" for in-memory DBs).
        conn.pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get::<_, String>(0))?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        migrations::migrate(&mut conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    /// Run `f` with the connection locked.
    pub(crate) fn with_conn<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let guard = self.conn.lock().map_err(|_| Error::LockPoisoned)?;
        f(&guard)
    }

    /// Current schema version (`PRAGMA user_version`).
    pub fn schema_version(&self) -> Result<u32> {
        self.with_conn(|c| Ok(c.pragma_query_value(None, "user_version", |r| r.get(0))?))
    }

    pub fn settings(&self) -> Settings<'_> {
        Settings { store: self }
    }
    pub fn model_roles(&self) -> ModelRoles<'_> {
        ModelRoles { store: self }
    }
    pub fn llm_calls(&self) -> LlmCalls<'_> {
        LlmCalls { store: self }
    }
    pub fn chooser_calls(&self) -> ChooserCalls<'_> {
        ChooserCalls { store: self }
    }
    pub fn files(&self) -> Files<'_> {
        Files { store: self }
    }
    pub fn blobs(&self) -> Blobs<'_> {
        Blobs { store: self }
    }
    pub fn works(&self) -> Works<'_> {
        Works { store: self }
    }
    pub fn pipeline(&self) -> Pipeline<'_> {
        Pipeline { store: self }
    }
    pub fn icloud(&self) -> Icloud<'_> {
        Icloud { store: self }
    }
    pub fn moves(&self) -> Moves<'_> {
        Moves { store: self }
    }
    pub fn agent_sessions(&self) -> AgentSessions<'_> {
        AgentSessions { store: self }
    }
    pub fn graph(&self) -> Graph<'_> {
        Graph { store: self }
    }
    pub fn fields(&self) -> Fields<'_> {
        Fields { store: self }
    }
    pub fn embeddings(&self) -> Embeddings<'_> {
        Embeddings { store: self }
    }
    pub fn custom_providers(&self) -> CustomProviders<'_> {
        CustomProviders { store: self }
    }
    pub fn translations(&self) -> Translations<'_> {
        Translations { store: self }
    }
    pub fn library(&self) -> LibrarySettings<'_> {
        LibrarySettings { store: self }
    }
}

#[cfg(test)]
mod tests;
