//! `Client` facade: resolves provider -> endpoint/headers and dispatches by protocol.

use crate::error::{Error, Result};
use crate::models::{parse_models, ConnectionTest};
use crate::openai::OpenAiChat;
use crate::protocol::{ChatProtocol, Target};
use crate::registry::{Protocol, Provider, Registry};
use crate::secrets::Secret;
use crate::types::*;
use futures::stream::{self, BoxStream};
use futures::{StreamExt, TryStreamExt};
use reqwest::header::{AUTHORIZATION, HeaderValue};
use std::sync::{RwLock, RwLockReadGuard};
use std::time::{Duration, Instant};

/// No byte, and no chat event, from the provider for this long: the request fails instead of
/// waiting on. Generous, since reasoning models may think silently before the first byte.
const STALL_TIMEOUT: Duration = Duration::from_secs(300);

/// Fail `events` once `limit` passes without a chat event. The socket's read timeout alone is
/// not enough: SSE keep-alive comments (`: ping`) count as reads but carry no event, so a
/// provider that pings forever and never answers would still hang the caller.
pub fn stall_guard(
    events: BoxStream<'static, Result<ChatEvent>>,
    limit: Duration,
) -> BoxStream<'static, Result<ChatEvent>> {
    stream::unfold(Some(events), move |s| async move {
        let mut s = s?;
        match tokio::time::timeout(limit, s.next()).await {
            Ok(Some(ev)) => Some((ev, Some(s))),
            Ok(None) => None,
            Err(_) => Some((
                Err(Error::Stream(format!("no reply from the provider for {} s", limit.as_secs()))),
                None,
            )),
        }
    })
    .boxed()
}

pub struct Client {
    /// Behind a lock so the user's own providers can be added and removed while running.
    registry: RwLock<Registry>,
    http: reqwest::Client,
    app_version: String,
    session_id: String,
}

fn new_session_id() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("paperca-{:x}-{:x}", nanos, std::process::id())
}

impl Client {
    pub fn new(registry: Registry) -> Self {
        Client {
            registry: RwLock::new(registry),
            http: reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(15))
                // A stream that goes silent (provider or proxy keeps the socket open and sends
                // nothing) used to hang forever, and with it whatever pipeline run was waiting:
                // the library showed 「后台处理中」 for hours. See also `stall_guard`.
                .read_timeout(STALL_TIMEOUT)
                .build()
                .expect("reqwest client"),
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            session_id: new_session_id(),
        }
    }

    /// Override the stable per-agent-session id sent as `x-opencode-session`.
    pub fn with_session_id(mut self, id: impl Into<String>) -> Self {
        self.session_id = id.into();
        self
    }

    pub fn with_app_version(mut self, v: impl Into<String>) -> Self {
        self.app_version = v.into();
        self
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// Read access; do not hold it across an `.await`.
    pub fn registry(&self) -> RwLockReadGuard<'_, Registry> {
        self.registry.read().unwrap_or_else(|e| e.into_inner())
    }

    pub fn registry_mut(&mut self) -> &mut Registry {
        self.registry.get_mut().unwrap_or_else(|e| e.into_inner())
    }

    /// Make `custom` the user-added providers (see [`Registry::set_custom`]).
    pub fn set_custom_providers(&self, custom: Vec<Provider>) -> Result<()> {
        self.registry
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .set_custom(custom)
    }

    fn provider(&self, id: &str) -> Result<Provider> {
        self.registry()
            .get(id)
            .cloned()
            .ok_or_else(|| Error::UnknownProvider(id.to_string()))
    }

    fn headers(&self, p: &Provider) -> Vec<(String, String)> {
        p.headers
            .iter()
            .map(|(k, v)| {
                (
                    k.clone(),
                    v.replace("{version}", &self.app_version)
                        .replace("{session_id}", &self.session_id),
                )
            })
            .collect()
    }

    fn check_key(p: &Provider, key: Option<&Secret>) -> Result<()> {
        if p.requires_key && key.is_none() {
            return Err(Error::MissingKey(p.id.clone()));
        }
        Ok(())
    }

    /// Resolve the endpoint for the protocol we can speak. Anthropic Messages is a TODO (M1).
    fn target(&self, p: &Provider, model: &str) -> Result<(Protocol, Target)> {
        match p.endpoint(Protocol::OpenaiChat) {
            Some(ep) => Ok((
                Protocol::OpenaiChat,
                Target {
                    base_url: ep.base_url.clone(),
                    model: model.to_string(),
                    headers: self.headers(p),
                },
            )),
            None if p.endpoint(Protocol::AnthropicMessages).is_some() => {
                Err(Error::Unsupported("anthropic_messages"))
            }
            None => Err(Error::NoEndpoint(p.id.clone())),
        }
    }

    pub fn chat_stream(
        &self,
        provider_id: &str,
        model: &str,
        key: Option<&Secret>,
        request: &ChatRequest,
    ) -> BoxStream<'static, Result<ChatEvent>> {
        let prep = (|| {
            let p = self.provider(provider_id)?;
            Self::check_key(&p, key)?;
            self.target(&p, model)
        })();
        match prep {
            Ok((Protocol::OpenaiChat, t)) => {
                stall_guard(OpenAiChat.stream(&self.http, &t, key, request), STALL_TIMEOUT)
            }
            Ok((Protocol::AnthropicMessages, _)) => {
                stream::once(async { Err(Error::Unsupported("anthropic_messages")) }).boxed()
            }
            Err(e) => stream::once(async move { Err(e) }).boxed(),
        }
    }

    /// `GET models_endpoint`; returns ids plus context window when the provider reports it.
    pub async fn list_models(
        &self,
        provider_id: &str,
        key: Option<&Secret>,
    ) -> Result<Vec<ModelInfo>> {
        let p = self.provider(provider_id)?;
        Self::check_key(&p, key)?;
        if !p.models.is_empty() {
            return Ok(p.models.iter().map(|id| ModelInfo { id: id.clone(), context_window: None }).collect());
        }
        let url = p
            .models_url()
            .ok_or_else(|| Error::NoEndpoint(p.id.clone()))?;
        let mut rb = self.http.get(url).timeout(Duration::from_secs(30));
        for (k, v) in self.headers(&p) {
            rb = rb.header(k, v);
        }
        if let Some(k) = key {
            let mut v = HeaderValue::from_str(&format!("Bearer {}", k.expose()))
                .map_err(|_| Error::Provider("API key has invalid characters".into()))?;
            v.set_sensitive(true);
            rb = rb.header(AUTHORIZATION, v);
        }
        let resp = rb.send().await?;
        let status = resp.status();
        let text = resp.text().await?;
        if !status.is_success() {
            return Err(Error::Http {
                status: status.as_u16(),
                body: text.chars().take(1000).collect(),
            });
        }
        parse_models(&text)
    }

    /// Minimal "Reply with exactly: pong" request; `max_tokens` 1024 for thinking tokens.
    pub async fn test_connection(
        &self,
        provider_id: &str,
        key: Option<&Secret>,
        model: &str,
    ) -> Result<ConnectionTest> {
        let req = ChatRequest::new(vec![Message::User("Reply with exactly: pong".into())])
            .with_max_tokens(1024);
        let start = Instant::now();
        let mut text = String::new();
        let mut s = self.chat_stream(provider_id, model, key, &req);
        while let Some(ev) = s.try_next().await? {
            if let ChatEvent::TextDelta(t) = ev {
                text.push_str(&t);
            }
        }
        Ok(ConnectionTest {
            latency: start.elapsed(),
            got_text: !text.trim().is_empty(),
            text,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_stream_that_pings_but_never_answers_fails() {
        // SSE comments only: the socket keeps reading, no event ever comes.
        let pings = stream::unfold((), |_| async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            Some((Ok::<_, std::io::Error>(b": ping\n\n".to_vec()), ()))
        });
        let events = crate::openai::events_from_bytes(pings);
        let mut s = stall_guard(events, Duration::from_secs(1));
        match s.next().await {
            Some(Err(Error::Stream(m))) => assert!(m.contains("1 s"), "{m}"),
            other => panic!("expected a stall error, got {other:?}"),
        }
        assert!(s.next().await.is_none(), "nothing after the stall error");
    }

    #[tokio::test]
    async fn events_within_the_limit_pass_through() {
        let body = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n",
        );
        let bytes = stream::iter(vec![Ok::<_, std::io::Error>(body.as_bytes().to_vec())]);
        let all: Vec<_> = stall_guard(crate::openai::events_from_bytes(bytes), Duration::from_secs(60)).collect().await;
        assert!(all.iter().all(|e| e.is_ok()), "{all:?}");
        assert!(all.iter().any(|e| matches!(e, Ok(ChatEvent::TextDelta(t)) if t == "hi")));
    }
}
