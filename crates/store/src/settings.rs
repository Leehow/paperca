//! Typed key/value settings stored as JSON.

use crate::{Result, Store};
use rusqlite::OptionalExtension;
use serde::{Serialize, de::DeserializeOwned};

/// Borrowed handle over the `settings` table. Obtain via [`Store::settings`].
pub struct Settings<'a> {
    pub(crate) store: &'a Store,
}

impl Settings<'_> {
    /// Fetch and deserialize `key`; `None` if unset.
    pub fn get<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        let raw: Option<String> = self.store.with_conn(|c| {
            Ok(c.query_row(
                "SELECT value_json FROM settings WHERE key = ?1",
                [key],
                |r| r.get(0),
            )
            .optional()?)
        })?;
        match raw {
            Some(s) => Ok(Some(serde_json::from_str(&s)?)),
            None => Ok(None),
        }
    }

    /// Serialize and upsert `value` under `key`.
    pub fn set<T: Serialize + ?Sized>(&self, key: &str, value: &T) -> Result<()> {
        let json = serde_json::to_string(value)?;
        self.store.with_conn(|c| {
            c.execute(
                "INSERT INTO settings(key, value_json, updated_at)
                 VALUES (?1, ?2, CAST(strftime('%s','now') AS INTEGER) * 1000)
                 ON CONFLICT(key) DO UPDATE SET
                    value_json = excluded.value_json, updated_at = excluded.updated_at",
                (key, json),
            )?;
            Ok(())
        })
    }

    /// Remove `key` (no-op if absent).
    pub fn delete(&self, key: &str) -> Result<()> {
        self.store.with_conn(|c| {
            c.execute("DELETE FROM settings WHERE key = ?1", [key])?;
            Ok(())
        })
    }
}
