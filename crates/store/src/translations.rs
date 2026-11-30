//! The reader's 框选翻译: one row per box translated on a file's page, read back as markers.

use crate::{Result, Store};
use rusqlite::params;

#[derive(Debug, Clone, PartialEq)]
pub struct TranslationRow {
    pub id: i64,
    pub page: i64,
    /// `[l, t, r, b]`, fractions of the page as shown (top-left origin).
    pub region: [f64; 4],
    pub source: String,
    pub text: String,
    pub model: Option<String>,
    /// Unix ms.
    pub at: i64,
}

pub struct Translations<'a> {
    pub(crate) store: &'a Store,
}

impl Translations<'_> {
    pub fn add(&self, blob_sha: &str, page: i64, region: [f64; 4], source: &str, text: &str, model: Option<&str>) -> Result<TranslationRow> {
        let at = crate::icloud::now_ms();
        let [l, t, r, b] = region;
        self.store.with_conn(|c| {
            c.execute(
                "INSERT INTO translations (blob_sha, page, l, t, r, b, source, text, model, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![blob_sha, page, l, t, r, b, source, text, model, at],
            )?;
            Ok(TranslationRow { id: c.last_insert_rowid(), page, region, source: source.into(), text: text.into(), model: model.map(Into::into), at })
        })
    }

    /// The file's translations, by page then top to bottom.
    pub fn for_blob(&self, blob_sha: &str) -> Result<Vec<TranslationRow>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare(
                "SELECT id, page, l, t, r, b, source, text, model, at FROM translations WHERE blob_sha = ?1 ORDER BY page, t, id",
            )?;
            let rows = st
                .query_map([blob_sha], |r| {
                    Ok(TranslationRow {
                        id: r.get(0)?,
                        page: r.get(1)?,
                        region: [r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?],
                        source: r.get(6)?,
                        text: r.get(7)?,
                        model: r.get(8)?,
                        at: r.get(9)?,
                    })
                })?
                .collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    pub fn delete(&self, id: i64) -> Result<()> {
        self.store.with_conn(|c| {
            c.execute("DELETE FROM translations WHERE id = ?1", [id])?;
            Ok(())
        })
    }
}
