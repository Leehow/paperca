use crate::error::Result;
use crate::secrets::Secret;
use crate::types::{ChatEvent, ChatRequest};
use futures::stream::BoxStream;

/// A resolved call target: endpoint base URL, model and expanded extra headers.
#[derive(Debug, Clone)]
pub struct Target {
    pub base_url: String,
    pub model: String,
    pub headers: Vec<(String, String)>,
}

pub trait ChatProtocol: Send + Sync {
    fn stream(
        &self,
        http: &reqwest::Client,
        target: &Target,
        key: Option<&Secret>,
        req: &ChatRequest,
    ) -> BoxStream<'static, Result<ChatEvent>>;
}
