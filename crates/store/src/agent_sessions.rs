//! Assistant conversations (DESIGN §10.1): one row per conversation, its messages in order as
//! the agent keeps them (JSON of `paperca_llm::Message`, provider reasoning payloads included,
//! so a conversation can be continued exactly).

use crate::{Result, Store};
use rusqlite::{OptionalExtension, params};

#[derive(Debug, Clone, PartialEq)]
pub struct SessionRow {
    pub id: i64,
    pub title: String,
    /// Unix ms of the last message.
    pub at: i64,
    pub messages: i64,
    /// What answers it (`{"backend": "codex", "thread": "…"}`); `None` for our own agent.
    pub scope: Option<String>,
}

pub struct AgentSessions<'a> {
    pub(crate) store: &'a Store,
}

impl AgentSessions<'_> {
    pub fn create(&self, title: &str) -> Result<i64> {
        self.store.with_conn(|c| {
            c.execute("INSERT INTO agent_sessions (title, at) VALUES (?1, ?2)", params![title, crate::icloud::now_ms()])?;
            Ok(c.last_insert_rowid())
        })
    }

    /// The conversation's scope JSON (which agent answers it and its own conversation id).
    pub fn set_scope(&self, id: i64, scope_json: &str) -> Result<()> {
        self.store.with_conn(|c| {
            c.execute("UPDATE agent_sessions SET scope_json = ?2 WHERE id = ?1", params![id, scope_json])?;
            Ok(())
        })
    }

    pub fn scope(&self, id: i64) -> Result<Option<String>> {
        self.store.with_conn(|c| {
            Ok(c.query_row("SELECT scope_json FROM agent_sessions WHERE id = ?1", [id], |r| r.get::<_, Option<String>>(0))
                .optional()?
                .flatten())
        })
    }

    /// Append messages (`(role, content_json)`) in order and touch the conversation.
    pub fn append(&self, id: i64, msgs: &[(String, String)]) -> Result<()> {
        let now = crate::icloud::now_ms();
        self.store.with_conn(|c| {
            let tx = c.unchecked_transaction()?;
            for (role, json) in msgs {
                tx.execute(
                    "INSERT INTO agent_messages (session_id, role, content_json, at) VALUES (?1, ?2, ?3, ?4)",
                    params![id, role, json, now],
                )?;
            }
            tx.execute("UPDATE agent_sessions SET at = ?2 WHERE id = ?1", params![id, now])?;
            tx.commit()?;
            Ok(())
        })
    }

    /// Replace all of the conversation's messages (a turn taken out), keeping their order.
    pub fn replace(&self, id: i64, msgs: &[(String, String)]) -> Result<()> {
        let now = crate::icloud::now_ms();
        self.store.with_conn(|c| {
            let tx = c.unchecked_transaction()?;
            tx.execute("DELETE FROM agent_messages WHERE session_id = ?1", [id])?;
            for (role, json) in msgs {
                tx.execute(
                    "INSERT INTO agent_messages (session_id, role, content_json, at) VALUES (?1, ?2, ?3, ?4)",
                    params![id, role, json, now],
                )?;
            }
            tx.commit()?;
            Ok(())
        })
    }

    /// The messages' JSON in order; `None` for an unknown conversation.
    pub fn messages(&self, id: i64) -> Result<Option<Vec<String>>> {
        self.store.with_conn(|c| {
            let exists: Option<i64> = c.query_row("SELECT id FROM agent_sessions WHERE id = ?1", [id], |r| r.get(0)).optional()?;
            if exists.is_none() {
                return Ok(None);
            }
            let mut st = c.prepare("SELECT content_json FROM agent_messages WHERE session_id = ?1 ORDER BY id")?;
            Ok(Some(st.query_map([id], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?))
        })
    }

    /// Conversations with at least one message, most recent first.
    pub fn list(&self, limit: i64) -> Result<Vec<SessionRow>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare(
                "SELECT s.id, COALESCE(s.title, ''), s.at, (SELECT COUNT(*) FROM agent_messages m WHERE m.session_id = s.id) n, s.scope_json \
                 FROM agent_sessions s WHERE n > 0 ORDER BY s.at DESC, s.id DESC LIMIT ?1",
            )?;
            Ok(st
                .query_map([limit], |r| Ok(SessionRow { id: r.get(0)?, title: r.get(1)?, at: r.get(2)?, messages: r.get(3)?, scope: r.get(4)? }))?
                .collect::<std::result::Result<_, _>>()?)
        })
    }

    pub fn delete(&self, id: i64) -> Result<()> {
        self.store.with_conn(|c| {
            c.execute("DELETE FROM agent_sessions WHERE id = ?1", [id])?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::Store;

    #[test]
    fn create_append_list_delete() {
        let s = Store::open_in_memory().unwrap();
        let a = s.agent_sessions();
        let id = a.create("二次电子").unwrap();
        let empty = a.create("never used").unwrap();
        assert!(a.list(10).unwrap().is_empty(), "no messages yet: not listed");
        a.append(id, &[("system".into(), "\"s\"".into()), ("user".into(), "\"q\"".into())]).unwrap();
        let l = a.list(10).unwrap();
        assert_eq!((l.len(), l[0].id, l[0].messages, l[0].title.as_str()), (1, id, 2, "二次电子"));
        assert_eq!(a.messages(id).unwrap().unwrap(), ["\"s\"", "\"q\""]);
        assert_eq!(a.messages(empty).unwrap().unwrap().len(), 0);
        assert!(a.messages(999).unwrap().is_none());
        assert_eq!(a.scope(id).unwrap(), None);
        a.set_scope(id, r#"{"backend":"codex"}"#).unwrap();
        assert_eq!(a.scope(id).unwrap().as_deref(), Some(r#"{"backend":"codex"}"#));
        assert_eq!(a.list(10).unwrap()[0].scope.as_deref(), Some(r#"{"backend":"codex"}"#));
        a.replace(id, &[("system".into(), "\"s\"".into())]).unwrap();
        assert_eq!(a.messages(id).unwrap().unwrap(), ["\"s\""]);
        a.delete(id).unwrap();
        assert!(a.messages(id).unwrap().is_none());
    }
}
