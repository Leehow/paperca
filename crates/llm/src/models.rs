//! `/models` parsing and connection-test result.

use crate::error::{Error, Result};
use crate::types::ModelInfo;
use serde_json::Value;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct ConnectionTest {
    pub latency: Duration,
    pub got_text: bool,
    pub text: String,
}

const CONTEXT_KEYS: &[&str] = &[
    "context_length",
    "context_window",
    "max_context_length",
    "max_model_len",
    "max_input_tokens",
    "context_size",
];

/// Accepts `{"data":[{id,..}]}` (OpenAI shape), `{"models":[..]}` or a bare array.
pub fn parse_models(text: &str) -> Result<Vec<ModelInfo>> {
    let v: Value = serde_json::from_str(text)?;
    let arr = v
        .get("data")
        .or_else(|| v.get("models"))
        .unwrap_or(&v)
        .as_array()
        .ok_or_else(|| Error::Json("models response has no list".into()))?;
    Ok(arr
        .iter()
        .filter_map(|m| {
            let id = match m {
                Value::String(s) => s.clone(),
                _ => m.get("id").and_then(Value::as_str)?.to_string(),
            };
            let context_window = CONTEXT_KEYS
                .iter()
                .find_map(|k| m.get(*k).and_then(Value::as_u64));
            Some(ModelInfo { id, context_window })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ids_and_context() {
        let m = parse_models(
            r#"{"object":"list","data":[{"id":"a","context_length":1000000},{"id":"b"}]}"#,
        )
        .unwrap();
        assert_eq!(m[0], ModelInfo { id: "a".into(), context_window: Some(1_000_000) });
        assert_eq!(m[1], ModelInfo { id: "b".into(), context_window: None });
        assert!(parse_models("{}").is_err());
    }
}
