//! User-added OpenAI-compatible providers: everything about them except the API key.

use crate::{Error, Result, Store};
use rusqlite::params;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomProviderRow {
    /// `custom-<8 hex>`, made by the app; also names the key (`CUSTOM_<8 HEX>_API_KEY`).
    pub id: String,
    pub name: String,
    /// OpenAI-compatible, `/v1` style; chat goes to `<base_url>/chat/completions`.
    pub base_url: String,
    pub requires_key: bool,
    /// `yes`, `no` or `unknown` (the registry's `image_input`).
    pub image_input: String,
    /// Model ids the user typed or fetched; may be empty (then `/models` is asked).
    pub models: Vec<String>,
}

pub struct CustomProviders<'a> {
    pub(crate) store: &'a Store,
}

const COLS: &str = "id, name, base_url, requires_key, image_input, models";

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(CustomProviderRow, String)> {
    Ok((
        CustomProviderRow {
            id: r.get(0)?,
            name: r.get(1)?,
            base_url: r.get(2)?,
            requires_key: r.get::<_, i64>(3)? != 0,
            image_input: r.get(4)?,
            models: Vec::new(),
        },
        r.get(5)?,
    ))
}

fn finish((mut p, models): (CustomProviderRow, String)) -> Result<CustomProviderRow> {
    p.models = serde_json::from_str(&models)?;
    Ok(p)
}

impl CustomProviders<'_> {
    /// All of them, oldest first.
    pub fn list(&self) -> Result<Vec<CustomProviderRow>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare(&format!("SELECT {COLS} FROM custom_providers ORDER BY created_at, id"))?;
            let raw: Vec<_> = st.query_map([], row)?.collect::<std::result::Result<_, _>>()?;
            raw.into_iter().map(finish).collect()
        })
    }

    pub fn get(&self, id: &str) -> Result<Option<CustomProviderRow>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare(&format!("SELECT {COLS} FROM custom_providers WHERE id = ?1"))?;
            let raw: Option<_> = st.query_map([id], row)?.next().transpose()?;
            raw.map(finish).transpose()
        })
    }

    pub fn insert(&self, p: &CustomProviderRow) -> Result<()> {
        let models = serde_json::to_string(&p.models)?;
        let at = crate::icloud::now_ms();
        self.store.with_conn(|c| {
            c.execute(
                "INSERT INTO custom_providers (id, name, base_url, requires_key, image_input, models, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![p.id, p.name, p.base_url, p.requires_key, p.image_input, models, at],
            )?;
            Ok(())
        })
    }

    /// Replace everything but the id; errs when there is no such provider.
    pub fn update(&self, p: &CustomProviderRow) -> Result<()> {
        let models = serde_json::to_string(&p.models)?;
        let n = self.store.with_conn(|c| {
            Ok(c.execute(
                "UPDATE custom_providers SET name = ?2, base_url = ?3, requires_key = ?4, image_input = ?5, models = ?6 WHERE id = ?1",
                params![p.id, p.name, p.base_url, p.requires_key, p.image_input, models],
            )?)
        })?;
        if n == 0 {
            return Err(Error::Sqlite(rusqlite::Error::QueryReturnedNoRows));
        }
        Ok(())
    }

    pub fn delete(&self, id: &str) -> Result<()> {
        self.store.with_conn(|c| {
            c.execute("DELETE FROM custom_providers WHERE id = ?1", [id])?;
            Ok(())
        })
    }
}
