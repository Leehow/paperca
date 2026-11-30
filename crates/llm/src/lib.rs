//! paperca-llm: provider registry, .env-file secrets and streaming chat clients (DESIGN §11).

mod client;
mod error;
mod models;
mod openai;
mod protocol;
mod registry;
pub mod secrets;
mod types;

pub use client::{Client, stall_guard};
pub use error::{Error, Result};
pub use models::{ConnectionTest, parse_models};
pub use openai::{OpenAiChat, build_body, events_from_bytes};
pub use protocol::{ChatProtocol, Target};
pub use registry::{
    Billing, BillingKind, Endpoint, ImageInput, Protocol, Provider, Quirks, Registry,
};
pub use secrets::{Secret, SecretFile};
pub use types::*;
