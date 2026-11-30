//! Wire types shared with the UI (`docs/m4-agent.md`): snake_case, `kind`-tagged events.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Which screen the user is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum View {
    Library,
    Paper,
    /// A page in the built-in browser.
    Web,
}

/// The paper on screen (`view == "paper"`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PaperView {
    pub paper_id: i64,
    pub title: String,
    pub page: u32,
    pub page_count: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OpenTab {
    pub paper_id: i64,
    pub title: String,
}

/// What the user is looking at when they send a message. Sent with every message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentContext {
    pub view: View,
    #[serde(default)]
    pub paper: Option<PaperView>,
    #[serde(default)]
    pub selected_paper_id: Option<i64>,
    #[serde(default)]
    pub search_query: Option<String>,
    #[serde(default)]
    pub open_tabs: Vec<OpenTab>,
    /// The page in front of the built-in browser, when a web tab is in front.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_page: Option<WebPageView>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WebPageView {
    pub url: String,
    #[serde(default)]
    pub title: String,
}

impl Default for AgentContext {
    fn default() -> Self {
        AgentContext {
            view: View::Library,
            paper: None,
            selected_paper_id: None,
            search_query: None,
            open_tabs: Vec::new(),
            web_page: None,
        }
    }
}

/// Streamed to the UI over the `on_event` channel of `agent_send`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AgentEvent {
    /// A model call starts (1-based).
    Step { n: u32 },
    /// Reasoning delta.
    Reasoning { text: String },
    /// Delta of the visible answer.
    Text { text: String },
    ToolStart { id: String, name: String, args: Value },
    /// `summary`: short Chinese, e.g. "找到 8 篇" / "读了第 3–5 页" / the error.
    ToolEnd { id: String, ok: bool, summary: String },
    /// UI action from the `open_paper` tool.
    OpenPaper { paper_id: i64, page: Option<u32> },
    Done { steps: u32, tokens_in: u64, tokens_out: u64, cancelled: bool },
    /// The turn failed; nothing else follows.
    Error { message: String },
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn events_match_the_contract() {
        let cases = [
            (AgentEvent::Step { n: 1 }, json!({"kind": "step", "n": 1})),
            (AgentEvent::Reasoning { text: "r".into() }, json!({"kind": "reasoning", "text": "r"})),
            (AgentEvent::Text { text: "t".into() }, json!({"kind": "text", "text": "t"})),
            (
                AgentEvent::ToolStart { id: "c1".into(), name: "read_pages".into(), args: json!({"paper_id": 3}) },
                json!({"kind": "tool_start", "id": "c1", "name": "read_pages", "args": {"paper_id": 3}}),
            ),
            (
                AgentEvent::ToolEnd { id: "c1".into(), ok: true, summary: "读了第 3 页".into() },
                json!({"kind": "tool_end", "id": "c1", "ok": true, "summary": "读了第 3 页"}),
            ),
            (
                AgentEvent::OpenPaper { paper_id: 7, page: None },
                json!({"kind": "open_paper", "paper_id": 7, "page": null}),
            ),
            (
                AgentEvent::OpenPaper { paper_id: 7, page: Some(4) },
                json!({"kind": "open_paper", "paper_id": 7, "page": 4}),
            ),
            (
                AgentEvent::Done { steps: 2, tokens_in: 10, tokens_out: 5, cancelled: false },
                json!({"kind": "done", "steps": 2, "tokens_in": 10, "tokens_out": 5, "cancelled": false}),
            ),
            (AgentEvent::Error { message: "x".into() }, json!({"kind": "error", "message": "x"})),
        ];
        for (ev, want) in cases {
            assert_eq!(serde_json::to_value(&ev).unwrap(), want);
        }
    }

    #[test]
    fn context_parses_both_views() {
        let paper: AgentContext = serde_json::from_value(json!({
            "view": "paper",
            "paper": {"paper_id": 12, "title": "T", "page": 3, "page_count": 14},
            "selected_paper_id": null,
            "search_query": null,
            "open_tabs": [{"paper_id": 12, "title": "T"}]
        }))
        .unwrap();
        assert_eq!(paper.view, View::Paper);
        assert_eq!(paper.paper.as_ref().unwrap().page, 3);
        assert_eq!(paper.open_tabs.len(), 1);

        let lib: AgentContext = serde_json::from_value(json!({
            "view": "library", "paper": null, "selected_paper_id": 5,
            "search_query": "cryo", "open_tabs": []
        }))
        .unwrap();
        assert_eq!(lib.view, View::Library);
        assert_eq!(lib.selected_paper_id, Some(5));
        assert_eq!(lib.search_query.as_deref(), Some("cryo"));
    }
}
