//! Protocol-neutral chat types.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Default `max_tokens`: generous because reasoning tokens count against it.
pub const DEFAULT_MAX_TOKENS: u32 = 8192;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub args: Value,
}

/// An image kept as a file (the assistant's data folder); the bytes are read when a request
/// is built, so a stored conversation holds only this reference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageRef {
    pub path: String,
    /// `image/png`, `image/jpeg`, `image/webp` or `image/gif`.
    pub mime: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Message {
    System(String),
    User(String),
    /// A user message with pictures attached.
    UserImages { text: String, images: Vec<ImageRef> },
    Assistant {
        text: Option<String>,
        tool_calls: Vec<ToolCall>,
        /// Provider reasoning payload, kept verbatim (`ChatEvent::Done::raw_reasoning`)
        /// and sent back as `reasoning_content` unchanged.
        reasoning: Option<Value>,
    },
    Tool {
        tool_call_id: String,
        content: String,
    },
}

/// Tool definition (OpenAI function format on the wire).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    /// JSON Schema object.
    pub parameters: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChatRequest {
    pub messages: Vec<Message>,
    pub tools: Vec<ToolDef>,
    pub max_tokens: u32,
}

impl ChatRequest {
    pub fn new(messages: Vec<Message>) -> Self {
        ChatRequest {
            messages,
            tools: Vec::new(),
            max_tokens: DEFAULT_MAX_TOKENS,
        }
    }
    pub fn with_tools(mut self, tools: Vec<ToolDef>) -> Self {
        self.tools = tools;
        self
    }
    pub fn with_max_tokens(mut self, n: u32) -> Self {
        self.max_tokens = n;
        self
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
    pub reasoning_tokens: Option<u64>,
    /// OpenCode's `usage.opencode` object (cost/quota info), kept raw.
    pub opencode: Option<Value>,
    /// The whole `usage` object as received.
    pub raw: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FinishReason {
    Stop,
    Length,
    ToolCalls,
    ContentFilter,
    Other(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum ChatEvent {
    ReasoningDelta(String),
    TextDelta(String),
    ToolCall {
        id: String,
        name: String,
        args: Value,
    },
    Done {
        usage: Usage,
        raw_reasoning: Option<Value>,
        finish: FinishReason,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelInfo {
    pub id: String,
    pub context_window: Option<u64>,
}
