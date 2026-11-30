//! Log of every local chooser call (raw label logprobs and the answer), for later calibration.

use crate::{Result, Store};
use rusqlite::params;

#[derive(Debug, Clone, PartialEq)]
pub struct ChooserCallRecord {
    pub at: i64,
    pub question_id: String,
    pub kind: String,
    /// Model + prompt version string.
    pub version: String,
    pub state: String,
    pub options_json: String,
    /// Per run: option order, raw label logprobs, label mass, timings.
    pub runs_json: String,
    pub probabilities_json: String,
    pub choice: i64,
    pub answer: String,
    pub confidence: f64,
    pub label_mass: f64,
    pub temperature: f64,
    pub ms: i64,
}

pub struct ChooserCalls<'a> {
    pub(crate) store: &'a Store,
}

impl ChooserCalls<'_> {
    pub fn record(&self, r: &ChooserCallRecord) -> Result<i64> {
        self.store.with_conn(|c| {
            c.execute(
                "INSERT INTO chooser_calls(at, question_id, kind, version, state, options_json, runs_json, \
                 probabilities_json, choice, answer, confidence, label_mass, temperature, ms) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
                params![
                    r.at,
                    r.question_id,
                    r.kind,
                    r.version,
                    r.state,
                    r.options_json,
                    r.runs_json,
                    r.probabilities_json,
                    r.choice,
                    r.answer,
                    r.confidence,
                    r.label_mass,
                    r.temperature,
                    r.ms
                ],
            )?;
            Ok(c.last_insert_rowid())
        })
    }

    pub fn count(&self) -> Result<i64> {
        self.store
            .with_conn(|c| Ok(c.query_row("SELECT COUNT(*) FROM chooser_calls", [], |r| r.get(0))?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_a_call() {
        let s = Store::open_in_memory().unwrap();
        let id = s
            .chooser_calls()
            .record(&ChooserCallRecord {
                at: 1,
                question_id: "doc_type_from_head".into(),
                kind: "choice".into(),
                version: "v".into(),
                state: "s".into(),
                options_json: "[]".into(),
                runs_json: "[{\"label_logprobs\":[-0.1,-2.3]}]".into(),
                probabilities_json: "[0.9,0.1]".into(),
                choice: 0,
                answer: "journal_article".into(),
                confidence: 0.8,
                label_mass: 0.99,
                temperature: 1.0,
                ms: 12,
            })
            .unwrap();
        assert!(id > 0);
        assert_eq!(s.chooser_calls().count().unwrap(), 1);
    }
}
