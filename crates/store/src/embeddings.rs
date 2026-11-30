//! Stored embeddings (DESIGN §8.2): a vector per work and per page of its primary PDF.

use crate::{Result, Store};
use rusqlite::params;

/// A stored vector: `page` `None` is the work as a whole.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredVector {
    pub work_id: i64,
    pub page: Option<i64>,
    pub vec: Vec<f32>,
}

/// A work whose vectors are not complete for a version.
#[derive(Debug, Clone, PartialEq)]
pub struct EmbedTask {
    pub work_id: i64,
    pub title: String,
    pub abstract_text: Option<String>,
    pub primary_sha: Option<String>,
    pub page_count: Option<i64>,
    pub has_work_vector: bool,
    /// Pages of the primary PDF already embedded.
    pub pages_done: Vec<i64>,
}

fn to_bytes(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

fn from_bytes(b: &[u8]) -> Vec<f32> {
    b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

pub struct Embeddings<'a> {
    pub(crate) store: &'a Store,
}

impl Embeddings<'_> {
    /// Works missing their work vector or some page vectors for `version` (pages up to
    /// `max_pages`), oldest work first.
    pub fn queue(&self, version: &str, max_pages: i64) -> Result<Vec<EmbedTask>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare(
                "SELECT w.id, COALESCE(w.title, ''), w.abstract, w.primary_blob_sha, b.page_count, \
                   EXISTS (SELECT 1 FROM embeddings e WHERE e.work_id = w.id AND e.page IS NULL AND e.version = ?1), \
                   (SELECT group_concat(e.page) FROM embeddings e WHERE e.work_id = w.id AND e.page IS NOT NULL AND e.version = ?1) \
                 FROM works w LEFT JOIN blobs b ON b.sha256 = w.primary_blob_sha \
                 WHERE NOT EXISTS (SELECT 1 FROM embeddings e WHERE e.work_id = w.id AND e.page IS NULL AND e.version = ?1) \
                    OR (SELECT COUNT(*) FROM embeddings e WHERE e.work_id = w.id AND e.page IS NOT NULL AND e.version = ?1) \
                       < MIN(COALESCE(b.page_count, 0), ?2) \
                 ORDER BY w.id",
            )?;
            let rows = st.query_map(params![version, max_pages], |r| {
                let done: Option<String> = r.get(6)?;
                Ok(EmbedTask {
                    work_id: r.get(0)?,
                    title: r.get(1)?,
                    abstract_text: r.get(2)?,
                    primary_sha: r.get(3)?,
                    page_count: r.get(4)?,
                    has_work_vector: r.get::<_, i64>(5)? != 0,
                    pages_done: done.map(|d| d.split(',').filter_map(|x| x.parse().ok()).collect()).unwrap_or_default(),
                })
            })?;
            Ok(rows.collect::<std::result::Result<_, _>>()?)
        })
    }

    /// Store (replace) one vector.
    pub fn put(&self, work_id: i64, sha: Option<&str>, page: Option<i64>, version: &str, vec: &[f32], has_image: bool) -> Result<()> {
        self.store.with_conn(|c| {
            c.execute(
                "DELETE FROM embeddings WHERE work_id = ?1 AND COALESCE(page, 0) = COALESCE(?2, 0) AND version = ?3",
                params![work_id, page, version],
            )?;
            c.execute(
                "INSERT INTO embeddings (work_id, blob_sha, page, version, dim, vec, has_image, at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![work_id, sha, page, version, vec.len() as i64, to_bytes(vec), has_image, crate::icloud::now_ms()],
            )?;
            Ok(())
        })
    }

    /// Every vector of `version`.
    pub fn all(&self, version: &str) -> Result<Vec<StoredVector>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare("SELECT work_id, page, vec FROM embeddings WHERE version = ?1 ORDER BY work_id, page")?;
            let rows = st.query_map([version], |r| {
                Ok(StoredVector { work_id: r.get(0)?, page: r.get(1)?, vec: from_bytes(&r.get::<_, Vec<u8>>(2)?) })
            })?;
            Ok(rows.collect::<std::result::Result<_, _>>()?)
        })
    }

    /// `(vectors, of which with a page picture)` stored for `version`.
    pub fn count(&self, version: &str) -> Result<(i64, i64)> {
        self.store.with_conn(|c| {
            Ok(c.query_row(
                "SELECT COUNT(*), COALESCE(SUM(has_image), 0) FROM embeddings WHERE version = ?1",
                [version],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?)
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::{Store, WorkMeta};

    #[test]
    fn queue_put_and_read_back() {
        let s = Store::open_in_memory().unwrap();
        let w = s.works().upsert_resolved(&WorkMeta { title: Some("T".into()), ..Default::default() }, &[]).unwrap();
        let e = s.embeddings();
        let q = e.queue("v1", 10).unwrap();
        assert_eq!((q.len(), q[0].has_work_vector), (1, false));
        e.put(w, None, None, "v1", &[0.6, 0.8], false).unwrap();
        e.put(w, None, None, "v1", &[1.0, 0.0], false).unwrap(); // replaces
        assert!(e.queue("v1", 10).unwrap().is_empty(), "no pages known: complete with the work vector");
        assert_eq!(e.queue("v2", 10).unwrap().len(), 1, "another version is embedded again");
        let all = e.all("v1").unwrap();
        assert_eq!(all, [super::StoredVector { work_id: w, page: None, vec: vec![1.0, 0.0] }]);
        assert_eq!(e.count("v1").unwrap(), (1, 0));
    }
}
