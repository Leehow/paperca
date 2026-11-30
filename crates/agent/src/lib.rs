//! paperca-agent: the assistant (DESIGN §10, IPC contract `docs/m4-agent.md`).
//!
//! A hand-written ReAct loop over provider-native tool calling: the model searches and
//! reads the library through read-only tools, then answers with `[[paper:ID#pN]]` citations.
//!
//! - [`Model`]: one streamed model call (the app uses [`CoreModel`], tests script it).
//! - [`PaperSource`]: what the tools read (the app uses `paperca_core::Library`).
//! - [`run_turn`]: the loop for one user message.
//! - [`Agent`]: in-memory sessions, one running turn per session, cancel and reset.

mod find;
pub mod images;
mod model;
mod prompt;
mod session;
mod source;
mod tools;
mod turn;
mod wire;

#[cfg(test)]
mod testing;

pub use model::{CoreModel, EventSink, Model};
pub use prompt::{SYSTEM_PROMPT, user_message};
pub mod cli;
pub mod external;
pub mod mcp;
pub use session::{Agent, HistoryItem, HistoryTurn, SessionInfo};
pub use source::PaperSource;
pub use tools::{MAX_VIEW_PAGES, ToolImage, ToolOutcome, run_tool, tool_defs};
pub use turn::{Emit, TurnOutcome, run_turn};
pub use wire::{AgentContext, AgentEvent, OpenTab, PaperView, View};

/// Model calls with tools per turn before a final no-tools answer is forced.
pub const MAX_STEPS: u32 = 12;
/// Each tool result is cut to this many characters before it goes to the model.
pub const MAX_TOOL_RESULT_CHARS: usize = 16_000;
/// When the messages exceed this many characters, the oldest tool results are compacted.
pub const MESSAGE_BUDGET_CHARS: usize = 200_000;
