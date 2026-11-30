//! LLM call ledger, used for usage display and subscription-window accounting.

use crate::{Result, Role, Store};

/// One finished LLM call. `at` is unix milliseconds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LlmCallRecord {
    pub provider: String,
    pub model: String,
    pub role: Option<Role>,
    pub purpose: String,
    pub tokens_in: u64,
    pub tokens_out: u64,
    pub reasoning_tokens: u64,
    pub latency_ms: u64,
    pub ok: bool,
    pub error: Option<String>,
    pub at: i64,
}

/// Summed usage over a window.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    pub calls: u64,
    pub tokens_in: u64,
    pub tokens_out: u64,
    pub reasoning_tokens: u64,
}

pub struct LlmCalls<'a> {
    pub(crate) store: &'a Store,
}

impl LlmCalls<'_> {
    /// Append a call; returns its row id.
    pub fn record(&self, r: &LlmCallRecord) -> Result<i64> {
        self.store.with_conn(|c| {
            c.execute(
                "INSERT INTO llm_calls(provider, model, role, purpose, tokens_in, tokens_out,
                    reasoning_tokens, latency_ms, ok, error, at)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
                rusqlite::params![
                    r.provider,
                    r.model,
                    r.role.map(Role::as_str),
                    r.purpose,
                    r.tokens_in as i64,
                    r.tokens_out as i64,
                    r.reasoning_tokens as i64,
                    r.latency_ms as i64,
                    r.ok,
                    r.error,
                    r.at
                ],
            )?;
            Ok(c.last_insert_rowid())
        })
    }

    /// Sum usage for `provider` over calls with `at >= since` (unix ms).
    /// Failed calls count in `calls`; their tokens (usually 0) are summed too.
    pub fn usage_since(&self, provider: &str, since: i64) -> Result<Usage> {
        self.store.with_conn(|c| {
            Ok(c.query_row(
                "SELECT COUNT(*), COALESCE(SUM(tokens_in),0), COALESCE(SUM(tokens_out),0),
                        COALESCE(SUM(reasoning_tokens),0)
                 FROM llm_calls WHERE provider = ?1 AND at >= ?2",
                rusqlite::params![provider, since],
                |r| {
                    Ok(Usage {
                        calls: r.get::<_, i64>(0)? as u64,
                        tokens_in: r.get::<_, i64>(1)? as u64,
                        tokens_out: r.get::<_, i64>(2)? as u64,
                        reasoning_tokens: r.get::<_, i64>(3)? as u64,
                    })
                },
            )?)
        })
    }
}
