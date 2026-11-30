//! The knowledge graph's storage (DESIGN §9): edges between works, research topics, paper
//! cards and concepts.

use crate::{Result, Store};
use rusqlite::{OptionalExtension, params};

#[derive(Debug, Clone, PartialEq)]
pub struct EdgeRow {
    pub src: i64,
    pub dst: i64,
    /// `cites` | `similar` | …
    pub kind: String,
    pub weight: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TopicRow {
    pub id: i64,
    pub name: String,
    pub description: Option<String>,
    pub size: i64,
    pub members_key: String,
}

/// A topic to store: its name and description may be reused from a topic with the same key.
#[derive(Debug, Clone, PartialEq)]
pub struct NewTopic {
    pub name: String,
    pub description: Option<String>,
    pub members: Vec<i64>,
    pub members_key: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConceptRow {
    pub id: i64,
    pub name: String,
    pub kind: Option<String>,
    /// Works linked to it or to concepts merged into it.
    pub works: i64,
}

/// A work whose paper card is missing for a version.
#[derive(Debug, Clone, PartialEq)]
pub struct CardTask {
    pub work_id: i64,
    pub title: String,
    pub abstract_text: Option<String>,
    pub primary_sha: Option<String>,
}

pub struct Graph<'a> {
    pub(crate) store: &'a Store,
}

impl Graph<'_> {
    /// `(work_id, referenced OpenAlex ids)` as the metadata records gave them.
    pub fn openalex_references(&self) -> Result<Vec<(i64, Vec<String>)>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare(
                "SELECT work_id, value_json FROM field_provenance WHERE field = 'referenced_openalex_ids' ORDER BY work_id",
            )?;
            let rows = st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
            let mut out: Vec<(i64, Vec<String>)> = Vec::new();
            for row in rows {
                let (w, j) = row?;
                let ids: Vec<String> = serde_json::from_str(&j).unwrap_or_default();
                match out.last_mut() {
                    Some((last, v)) if *last == w => v.extend(ids),
                    _ => out.push((w, ids)),
                }
            }
            Ok(out)
        })
    }

    /// `(openalex_id, work_id)` of every work that has one.
    pub fn openalex_ids(&self) -> Result<Vec<(String, i64)>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare("SELECT openalex_id, id FROM works WHERE openalex_id IS NOT NULL")?;
            Ok(st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<std::result::Result<_, _>>()?)
        })
    }

    /// Replace every edge of `kind` from `source` with `edges` (`(src, dst, weight)`).
    pub fn replace_edges(&self, kind: &str, source: &str, edges: &[(i64, i64, f64)]) -> Result<()> {
        let now = crate::icloud::now_ms();
        self.store.with_conn(|c| {
            let tx = c.unchecked_transaction()?;
            tx.execute("DELETE FROM edges WHERE type = ?1 AND source = ?2", params![kind, source])?;
            {
                let mut st = tx.prepare(
                    "INSERT OR REPLACE INTO edges (src_work, dst_work, type, weight, source, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                )?;
                for (s, d, w) in edges {
                    st.execute(params![s, d, kind, w, source, now])?;
                }
            }
            tx.commit()?;
            Ok(())
        })
    }

    /// Edges touching `work_id` (either end).
    pub fn edges_of(&self, work_id: i64) -> Result<Vec<EdgeRow>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare(
                "SELECT src_work, dst_work, type, COALESCE(weight, 1.0) FROM edges WHERE src_work = ?1 OR dst_work = ?1",
            )?;
            Ok(st
                .query_map([work_id], |r| Ok(EdgeRow { src: r.get(0)?, dst: r.get(1)?, kind: r.get(2)?, weight: r.get(3)? }))?
                .collect::<std::result::Result<_, _>>()?)
        })
    }

    /// Every edge.
    pub fn all_edges(&self) -> Result<Vec<EdgeRow>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare("SELECT src_work, dst_work, type, COALESCE(weight, 1.0) FROM edges")?;
            Ok(st
                .query_map([], |r| Ok(EdgeRow { src: r.get(0)?, dst: r.get(1)?, kind: r.get(2)?, weight: r.get(3)? }))?
                .collect::<std::result::Result<_, _>>()?)
        })
    }

    /// Name and description of a stored topic with these members, if one exists.
    pub fn topic_by_key(&self, key: &str) -> Result<Option<(String, Option<String>)>> {
        self.store.with_conn(|c| {
            Ok(c.query_row("SELECT name, description FROM topics WHERE members_key = ?1", [key], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?)
        })
    }

    /// Replace all topics and memberships.
    pub fn replace_topics(&self, topics: &[NewTopic]) -> Result<()> {
        let now = crate::icloud::now_ms();
        self.store.with_conn(|c| {
            let tx = c.unchecked_transaction()?;
            tx.execute("DELETE FROM work_topics", [])?;
            tx.execute("DELETE FROM topics", [])?;
            for t in topics {
                tx.execute(
                    "INSERT INTO topics (name, description, size, members_key, at) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![t.name, t.description, t.members.len() as i64, t.members_key, now],
                )?;
                let id = tx.last_insert_rowid();
                for w in &t.members {
                    tx.execute("INSERT OR REPLACE INTO work_topics (work_id, topic_id) VALUES (?1, ?2)", params![w, id])?;
                }
            }
            tx.commit()?;
            Ok(())
        })
    }

    /// Topics, largest first.
    pub fn topics(&self) -> Result<Vec<TopicRow>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare("SELECT id, name, description, size, members_key FROM topics ORDER BY size DESC, id")?;
            Ok(st
                .query_map([], |r| {
                    Ok(TopicRow { id: r.get(0)?, name: r.get(1)?, description: r.get(2)?, size: r.get(3)?, members_key: r.get(4)? })
                })?
                .collect::<std::result::Result<_, _>>()?)
        })
    }

    pub fn topic_members(&self, topic_id: i64) -> Result<Vec<i64>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare("SELECT work_id FROM work_topics WHERE topic_id = ?1 ORDER BY work_id")?;
            Ok(st.query_map([topic_id], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?)
        })
    }

    pub fn topic_of(&self, work_id: i64) -> Result<Option<TopicRow>> {
        self.store.with_conn(|c| {
            Ok(c.query_row(
                "SELECT t.id, t.name, t.description, t.size, t.members_key FROM topics t \
                 JOIN work_topics wt ON wt.topic_id = t.id WHERE wt.work_id = ?1",
                [work_id],
                |r| Ok(TopicRow { id: r.get(0)?, name: r.get(1)?, description: r.get(2)?, size: r.get(3)?, members_key: r.get(4)? }),
            )
            .optional()?)
        })
    }

    /// Works without a paper card of `version` (`model/prompt`).
    pub fn card_queue(&self, model: &str, prompt_version: &str) -> Result<Vec<CardTask>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare(
                "SELECT w.id, COALESCE(w.title, ''), w.abstract, w.primary_blob_sha FROM works w \
                 WHERE NOT EXISTS (SELECT 1 FROM paper_cards p WHERE p.work_id = w.id AND p.model = ?1 AND p.prompt_version = ?2) \
                 ORDER BY w.id",
            )?;
            Ok(st
                .query_map(params![model, prompt_version], |r| {
                    Ok(CardTask { work_id: r.get(0)?, title: r.get(1)?, abstract_text: r.get(2)?, primary_sha: r.get(3)? })
                })?
                .collect::<std::result::Result<_, _>>()?)
        })
    }

    /// Store a work's card and its concepts (`(name, kind)`, exact names; merging is separate).
    pub fn put_card(&self, work_id: i64, model: &str, prompt_version: &str, card_json: &str, concepts: &[(String, String)]) -> Result<()> {
        let now = crate::icloud::now_ms();
        self.store.with_conn(|c| {
            let tx = c.unchecked_transaction()?;
            tx.execute("DELETE FROM paper_cards WHERE work_id = ?1", [work_id])?;
            tx.execute(
                "INSERT INTO paper_cards (work_id, model, prompt_version, card_json, at) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![work_id, model, prompt_version, card_json, now],
            )?;
            tx.execute("DELETE FROM work_concepts WHERE work_id = ?1", [work_id])?;
            for (name, kind) in concepts {
                tx.execute("INSERT OR IGNORE INTO concepts (name, kind) VALUES (?1, ?2)", params![name, kind])?;
                let id: i64 = tx.query_row(
                    "SELECT id FROM concepts WHERE name = ?1 AND COALESCE(kind, '') = ?2",
                    params![name, kind],
                    |r| r.get(0),
                )?;
                tx.execute("INSERT OR IGNORE INTO work_concepts (work_id, concept_id, weight) VALUES (?1, ?2, 1.0)", params![work_id, id])?;
            }
            tx.commit()?;
            Ok(())
        })
    }

    /// The latest card of a work.
    pub fn card(&self, work_id: i64) -> Result<Option<String>> {
        self.store.with_conn(|c| {
            Ok(c.query_row("SELECT card_json FROM paper_cards WHERE work_id = ?1 ORDER BY at DESC LIMIT 1", [work_id], |r| r.get(0))
                .optional()?)
        })
    }

    /// Canonical concepts with their work counts (merged concepts count for their canonical
    /// one), most used first.
    pub fn concepts(&self, limit: i64) -> Result<Vec<ConceptRow>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare(
                "SELECT k.id, k.name, k.kind, COUNT(DISTINCT wc.work_id) n FROM concepts k \
                 JOIN concepts m ON COALESCE(m.canonical_id, m.id) = k.id \
                 JOIN work_concepts wc ON wc.concept_id = m.id \
                 WHERE k.canonical_id IS NULL GROUP BY k.id ORDER BY n DESC, k.name LIMIT ?1",
            )?;
            Ok(st
                .query_map([limit], |r| Ok(ConceptRow { id: r.get(0)?, name: r.get(1)?, kind: r.get(2)?, works: r.get(3)? }))?
                .collect::<std::result::Result<_, _>>()?)
        })
    }

    /// The canonical concepts of a work.
    pub fn concepts_of(&self, work_id: i64) -> Result<Vec<ConceptRow>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare(
                "SELECT k.id, k.name, k.kind, \
                   (SELECT COUNT(DISTINCT wc2.work_id) FROM concepts m2 JOIN work_concepts wc2 ON wc2.concept_id = m2.id \
                    WHERE COALESCE(m2.canonical_id, m2.id) = k.id) \
                 FROM work_concepts wc JOIN concepts m ON m.id = wc.concept_id \
                 JOIN concepts k ON k.id = COALESCE(m.canonical_id, m.id) \
                 WHERE wc.work_id = ?1 GROUP BY k.id ORDER BY k.kind, k.name",
            )?;
            Ok(st
                .query_map([work_id], |r| Ok(ConceptRow { id: r.get(0)?, name: r.get(1)?, kind: r.get(2)?, works: r.get(3)? }))?
                .collect::<std::result::Result<_, _>>()?)
        })
    }

    /// Works with a concept (or a concept merged into it).
    pub fn works_with_concept(&self, concept_id: i64) -> Result<Vec<i64>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare(
                "SELECT DISTINCT wc.work_id FROM work_concepts wc JOIN concepts m ON m.id = wc.concept_id \
                 WHERE COALESCE(m.canonical_id, m.id) = ?1 ORDER BY wc.work_id",
            )?;
            Ok(st.query_map([concept_id], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?)
        })
    }

    /// Concepts not merged anywhere yet, with their stored name vectors (if any).
    pub fn unmerged_concepts(&self) -> Result<Vec<(i64, String, Option<String>, Option<Vec<u8>>)>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare("SELECT id, name, kind, embedding FROM concepts WHERE canonical_id IS NULL ORDER BY id")?;
            Ok(st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<std::result::Result<_, _>>()?)
        })
    }

    pub fn set_concept_vector(&self, id: i64, vec: &[u8]) -> Result<()> {
        self.store.with_conn(|c| {
            c.execute("UPDATE concepts SET embedding = ?2 WHERE id = ?1", params![id, vec])?;
            Ok(())
        })
    }

    /// Merge `others` into `canonical` (and rename it).
    pub fn merge_concepts(&self, canonical: i64, name: &str, others: &[i64]) -> Result<()> {
        self.store.with_conn(|c| {
            let tx = c.unchecked_transaction()?;
            // The new name may already be taken by another concept of the same kind.
            let taken: Option<i64> = tx
                .query_row(
                    "SELECT id FROM concepts WHERE name = ?1 AND COALESCE(kind,'') = (SELECT COALESCE(kind,'') FROM concepts WHERE id = ?2) AND id != ?2",
                    params![name, canonical],
                    |r| r.get(0),
                )
                .optional()?;
            if taken.is_none() {
                tx.execute("UPDATE concepts SET name = ?2 WHERE id = ?1", params![canonical, name])?;
            }
            for o in others.iter().filter(|o| **o != canonical) {
                tx.execute("UPDATE concepts SET canonical_id = ?2 WHERE id = ?1 OR canonical_id = ?1", params![o, canonical])?;
            }
            tx.commit()?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::NewTopic;
    use crate::{Store, WorkMeta};

    #[test]
    fn edges_topics_cards_and_concepts() {
        let s = Store::open_in_memory().unwrap();
        let w = |t: &str| s.works().upsert_resolved(&WorkMeta { title: Some(t.into()), ..Default::default() }, &[]).unwrap();
        let (a, b, c) = (w("A"), w("B"), w("C"));
        let g = s.graph();
        g.replace_edges("cites", "openalex", &[(a, b, 1.0), (c, b, 1.0)]).unwrap();
        g.replace_edges("similar", "embedding", &[(a, c, 0.93)]).unwrap();
        assert_eq!(g.edges_of(b).unwrap().len(), 2);
        g.replace_edges("cites", "openalex", &[(a, b, 1.0)]).unwrap();
        assert_eq!(g.all_edges().unwrap().len(), 2, "replaced, the similar edge kept");

        g.replace_topics(&[NewTopic { name: "冷冻 FIB".into(), description: None, members: vec![a, c], members_key: "k1".into() }]).unwrap();
        let t = g.topics().unwrap();
        assert_eq!((t.len(), t[0].size), (1, 2));
        assert_eq!(g.topic_of(a).unwrap().unwrap().name, "冷冻 FIB");
        assert_eq!(g.topic_by_key("k1").unwrap().unwrap().0, "冷冻 FIB");

        assert_eq!(g.card_queue("m", "p1").unwrap().len(), 3);
        g.put_card(a, "m", "p1", "{}", &[("cryo-FIB".into(), "technique".into()), ("lamella".into(), "other".into())]).unwrap();
        g.put_card(c, "m", "p1", "{}", &[("cryo FIB milling".into(), "technique".into())]).unwrap();
        assert_eq!(g.card_queue("m", "p1").unwrap().len(), 1);
        let cs = g.unmerged_concepts().unwrap();
        let id = |n: &str| cs.iter().find(|x| x.1 == n).unwrap().0;
        g.merge_concepts(id("cryo-FIB"), "cryo-FIB milling", &[id("cryo FIB milling")]).unwrap();
        let top = g.concepts(10).unwrap();
        assert_eq!((top[0].name.as_str(), top[0].works), ("cryo-FIB milling", 2));
        assert_eq!(g.works_with_concept(top[0].id).unwrap(), [a, c]);
        assert_eq!(g.concepts_of(c).unwrap()[0].name, "cryo-FIB milling");
    }
}
