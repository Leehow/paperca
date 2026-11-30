//! Hand-rolled, ordered migrations tracked via `PRAGMA user_version`.

use crate::error::{Error, Result};
use rusqlite::Connection;

/// Ordered list; entry `i` upgrades the schema to version `i + 1`.
/// Never edit a shipped entry: append a new one.
pub(crate) const MIGRATIONS: &[&str] = &[
    include_str!("migrations/001_init.sql"),
    include_str!("migrations/002_scan.sql"),
    include_str!("migrations/003_pipeline.sql"),
    include_str!("migrations/004_icloud.sql"),
    include_str!("migrations/005_classify.sql"),
    include_str!("migrations/006_extract.sql"),
    include_str!("migrations/007_ocr.sql"),
    include_str!("migrations/008_books.sql"),
    include_str!("migrations/009_moves_trash.sql"),
    include_str!("migrations/010_embeddings.sql"),
    include_str!("migrations/011_graph.sql"),
    include_str!("migrations/012_disciplines.sql"),
    include_str!("migrations/013_translations.sql"),
    include_str!("migrations/014_custom_providers.sql"),
    include_str!("migrations/015_custom_providers_again.sql"),
];

/// Latest schema version this build understands.
pub const LATEST_VERSION: u32 = MIGRATIONS.len() as u32;

/// Apply every pending migration, each inside its own transaction.
pub(crate) fn migrate(conn: &mut Connection) -> Result<()> {
    let current: u32 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if current > LATEST_VERSION {
        return Err(Error::SchemaTooNew {
            found: current,
            supported: LATEST_VERSION,
        });
    }
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(current as usize) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        // PRAGMA user_version is transactional, so a failed script leaves the version untouched.
        tx.execute_batch(&format!("PRAGMA user_version = {}", i + 1))?;
        tx.commit()?;
    }
    Ok(())
}
