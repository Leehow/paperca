//! Discipline and sub-field of each work (DESIGN §9.5).
//!
//! One row per work, the latest classification. The model and prompt version are stored so a
//! newer version is classified again. This crate only stores the strings the model returned;
//! it does not decide what a paper is about.

use crate::{Result, Store};
use rusqlite::params;

/// A work that still needs a classification for one model and prompt version.
#[derive(Debug, Clone, PartialEq)]
pub struct FieldTask {
    pub work_id: i64,
    pub title: String,
    pub abstract_text: Option<String>,
    pub year: Option<i32>,
    pub venue: Option<String>,
    pub primary_sha: Option<String>,
}

/// The classification stored for a work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldRow {
    pub work_id: i64,
    pub discipline: String,
    pub subfield: String,
}

/// One sub-field and how many works use it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubfieldCount {
    pub discipline: String,
    pub subfield: String,
    pub works: i64,
}

pub struct Fields<'a> {
    pub(crate) store: &'a Store,
}

/// `model` / `prompt_version` of a classification the user made.
pub const USER: &str = "user";

impl Fields<'_> {
    /// Works with no row for this model and prompt version, oldest id first. A work the user
    /// classified is never asked about again.
    pub fn queue(&self, model: &str, prompt_version: &str) -> Result<Vec<FieldTask>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare(
                "SELECT w.id, COALESCE(w.title, ''), w.abstract, w.year, w.venue, w.primary_blob_sha FROM works w \
                 WHERE NOT EXISTS (SELECT 1 FROM work_fields f WHERE f.work_id = w.id \
                     AND ((f.model = ?1 AND f.prompt_version = ?2) OR f.model = 'user')) \
                 ORDER BY w.id",
            )?;
            Ok(st
                .query_map(params![model, prompt_version], |r| {
                    Ok(FieldTask {
                        work_id: r.get(0)?,
                        title: r.get(1)?,
                        abstract_text: r.get(2)?,
                        year: r.get(3)?,
                        venue: r.get(4)?,
                        primary_sha: r.get(5)?,
                    })
                })?
                .collect::<std::result::Result<_, _>>()?)
        })
    }

    /// Store (or replace) one work's classification.
    pub fn put(&self, work_id: i64, model: &str, prompt_version: &str, discipline: &str, subfield: &str) -> Result<()> {
        let now = crate::icloud::now_ms();
        self.store.with_conn(|c| {
            c.execute(
                "INSERT INTO work_fields (work_id, discipline, subfield, model, prompt_version, at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
                 ON CONFLICT(work_id) DO UPDATE SET discipline = excluded.discipline, subfield = excluded.subfield, \
                 model = excluded.model, prompt_version = excluded.prompt_version, at = excluded.at",
                params![work_id, discipline, subfield, model, prompt_version, now],
            )?;
            Ok(())
        })
    }

    /// The user's own classification of a work: kept as it is by later runs and merges.
    pub fn put_user(&self, work_id: i64, discipline: &str, subfield: &str) -> Result<()> {
        self.put(work_id, USER, USER, discipline, subfield)
    }

    /// Move the model's rows of `subfield` from `from` to the discipline `to` (one sub-field
    /// name lives under one discipline). Returns how many rows moved.
    pub fn move_subfield(&self, subfield: &str, from: &str, to: &str) -> Result<usize> {
        self.store.with_conn(|c| {
            Ok(c.execute(
                "UPDATE work_fields SET discipline = ?3 WHERE subfield = ?1 AND discipline = ?2 AND model != 'user'",
                params![subfield, from, to],
            )?)
        })
    }

    /// Every stored classification, by work id.
    pub fn all(&self) -> Result<Vec<FieldRow>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare("SELECT work_id, discipline, subfield FROM work_fields ORDER BY work_id")?;
            Ok(st
                .query_map([], |r| Ok(FieldRow { work_id: r.get(0)?, discipline: r.get(1)?, subfield: r.get(2)? }))?
                .collect::<std::result::Result<_, _>>()?)
        })
    }

    /// Distinct sub-fields, most used first.
    pub fn subfields(&self) -> Result<Vec<SubfieldCount>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare(
                "SELECT discipline, subfield, COUNT(*) FROM work_fields \
                 GROUP BY discipline, subfield ORDER BY COUNT(*) DESC, discipline, subfield",
            )?;
            Ok(st
                .query_map([], |r| Ok(SubfieldCount { discipline: r.get(0)?, subfield: r.get(1)?, works: r.get(2)? }))?
                .collect::<std::result::Result<_, _>>()?)
        })
    }

    /// Rename one sub-field within a discipline. Returns how many rows changed.
    pub fn rename_subfield(&self, discipline: &str, from: &str, to: &str) -> Result<usize> {
        self.store.with_conn(|c| {
            Ok(c.execute(
                "UPDATE work_fields SET subfield = ?1 WHERE discipline = ?2 AND subfield = ?3 AND subfield != ?1 AND model != 'user'",
                params![to, discipline, from],
            )?)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Store, WorkMeta};

    fn meta(title: &str) -> WorkMeta {
        WorkMeta {
            title: Some(title.into()),
            year: Some(2021),
            venue: Some("Nature".into()),
            abstract_text: Some(format!("About {title}.")),
            ..Default::default()
        }
    }

    #[test]
    fn queue_respects_model_and_prompt_version() {
        let s = Store::open_in_memory().unwrap();
        let a = s.works().upsert_resolved(&meta("AlphaFold"), &[]).unwrap();
        let b = s.works().upsert_resolved(&meta("RELION"), &[]).unwrap();
        let f = s.fields();
        let q = f.queue("test/m", "v1").unwrap();
        assert_eq!(q.len(), 2);
        assert_eq!(q[0].work_id, a);
        assert_eq!(q[0].title, "AlphaFold");
        assert_eq!(q[0].year, Some(2021));
        assert_eq!(q[0].venue.as_deref(), Some("Nature"));
        assert!(q[0].abstract_text.as_deref().unwrap().contains("AlphaFold"));

        f.put(a, "test/m", "v1", "生物学", "结构生物学").unwrap();
        assert_eq!(f.queue("test/m", "v1").unwrap().len(), 1);
        assert_eq!(f.queue("test/m", "v2").unwrap().len(), 2);
        assert_eq!(f.queue("other/m", "v1").unwrap().len(), 2);

        f.put(a, "test/m", "v1", "生物学", "蛋白质结构预测").unwrap();
        f.put(b, "test/m", "v1", "生物学", "结构生物").unwrap();
        let all = f.all().unwrap();
        assert_eq!(
            all,
            vec![
                FieldRow { work_id: a, discipline: "生物学".into(), subfield: "蛋白质结构预测".into() },
                FieldRow { work_id: b, discipline: "生物学".into(), subfield: "结构生物".into() },
            ]
        );
        let subs = f.subfields().unwrap();
        assert_eq!(subs.len(), 2);
        assert!(subs.iter().all(|s| s.works == 1));

        assert_eq!(f.rename_subfield("生物学", "结构生物", "结构生物学").unwrap(), 1);
        assert_eq!(f.rename_subfield("生物学", "结构生物", "结构生物学").unwrap(), 0);
        assert!(f.all().unwrap().iter().any(|r| r.work_id == b && r.subfield == "结构生物学"));

        s.with_conn(|c| {
            c.execute("DELETE FROM works WHERE id = ?1", [a])?;
            Ok(())
        })
        .unwrap();
        assert!(f.all().unwrap().iter().all(|r| r.work_id != a));
        assert!(f.put(999, "test/m", "v1", "生物学", "结构生物学").is_err());
    }
}
