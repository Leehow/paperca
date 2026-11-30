//! The model behind the loop: one streamed call per step.

use futures::future::BoxFuture;
use paperca_core::Core;
use paperca_llm::{ChatEvent, ChatRequest};
use paperca_store::Role;
use std::ops::ControlFlow;
use std::sync::Arc;

/// Receives each streamed event; `Break` stops reading the stream (cancellation).
pub type EventSink<'a> = &'a mut (dyn FnMut(&ChatEvent) -> ControlFlow<()> + Send);

/// One streamed model call. Implementations must not send sampling parameters and must
/// pass `Message::Assistant::reasoning` back verbatim (the `paperca-llm` client does both).
pub trait Model: Send + Sync {
    fn chat<'a>(&'a self, req: &'a ChatRequest, on_event: EventSink<'a>) -> BoxFuture<'a, Result<(), String>>;

    /// Whether this model takes pictures; the Chinese reason when it is known not to.
    fn image_input(&self) -> Result<(), String> {
        Ok(())
    }
}

/// The `agent` role model of the app, each call recorded in `llm_calls` (purpose `agent`).
pub struct CoreModel(pub Arc<Core>);

impl Model for CoreModel {
    fn image_input(&self) -> Result<(), String> {
        match self.0.role_image_input(Role::Agent) {
            Some((name, paperca_llm::ImageInput::No)) => {
                Err(format!("当前助手模型（{name}）不支持图片输入。去设置里换一个能看图的模型，或改用 Codex / Grok 回答。"))
            }
            _ => Ok(()),
        }
    }

    fn chat<'a>(&'a self, req: &'a ChatRequest, on_event: EventSink<'a>) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            self.0
                .chat_request(Role::Agent, "agent", req, on_event)
                .await
                .map_err(|e| e.to_string())
        })
    }
}
