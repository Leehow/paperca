//! The LLM gateway behind `Core`: the provider client, the `.env` key file and the
//! `llm_calls` ledger. Shared (`Arc`) with the pipeline's extract stage, so every model call,
//! interactive or batch, is recorded the same way and never sends sampling parameters.

use crate::{Result, msg, now_ms};
use futures::StreamExt;
use paperca_llm::{ChatEvent, ChatRequest, Client, Secret, SecretFile};
use paperca_store::{LlmCallRecord, ModelChoice, Role, Store};
use std::ops::ControlFlow;
use std::time::Instant;

pub(crate) struct Gateway {
    pub(crate) store: Store,
    pub(crate) client: Client,
    /// Provider API keys: `.env` (mode 0600) next to the database.
    pub(crate) keys: SecretFile,
}

pub(crate) struct Ledger<'a> {
    pub(crate) provider: &'a str,
    pub(crate) model: &'a str,
    pub(crate) role: Option<Role>,
    pub(crate) purpose: &'a str,
}

impl Gateway {
    pub(crate) fn require_provider(&self, id: &str) -> Result<()> {
        if self.client.registry().get(id).is_some() {
            Ok(())
        } else {
            Err(msg(format!("unknown provider: {id}")))
        }
    }

    pub(crate) fn key_for(&self, provider_id: &str) -> Result<Option<Secret>> {
        self.require_provider(provider_id)?;
        Ok(self.keys.get(provider_id)?)
    }

    /// The model chosen for `role`, if it is usable: a known provider and, when the provider
    /// needs one, a saved key.
    pub(crate) fn usable_choice(&self, role: Role) -> Option<ModelChoice> {
        let choice = self.store.model_roles().get(role).ok()??;
        let reg = self.client.registry();
        let provider = reg.get(&choice.provider_id)?;
        if provider.requires_key && !self.keys.has(&choice.provider_id).unwrap_or(false) {
            return None;
        }
        Some(choice)
    }

    /// Stream `req` to the model chosen for `role` and record the call with `purpose`.
    pub(crate) async fn chat_request(
        &self,
        role: Role,
        purpose: &str,
        req: &ChatRequest,
        on_event: impl FnMut(&ChatEvent) -> ControlFlow<()>,
    ) -> Result<()> {
        let choice = self
            .store
            .model_roles()
            .get(role)?
            .ok_or_else(|| msg(format!("no model chosen for role {}", role.as_str())))?;
        let l = Ledger {
            provider: &choice.provider_id,
            model: &choice.model,
            role: Some(role),
            purpose,
        };
        self.stream_recorded(&l, req, on_event).await
    }

    pub(crate) fn record(
        &self,
        l: &Ledger<'_>,
        latency_ms: u64,
        usage: Option<&paperca_llm::Usage>,
        error: Option<String>,
    ) {
        let rec = LlmCallRecord {
            provider: l.provider.to_string(),
            model: l.model.to_string(),
            role: l.role,
            purpose: l.purpose.to_string(),
            tokens_in: usage.map_or(0, |u| u.prompt_tokens),
            tokens_out: usage.map_or(0, |u| u.completion_tokens),
            reasoning_tokens: usage.and_then(|u| u.reasoning_tokens).unwrap_or(0),
            latency_ms,
            ok: error.is_none(),
            error,
            at: now_ms(),
        };
        // The ledger is bookkeeping; never fail the user's call over it.
        let _ = self.store.llm_calls().record(&rec);
    }

    pub(crate) async fn stream_recorded(
        &self,
        l: &Ledger<'_>,
        req: &ChatRequest,
        mut on_event: impl FnMut(&ChatEvent) -> ControlFlow<()>,
    ) -> Result<()> {
        let key = self.key_for(l.provider)?;
        let start = Instant::now();
        let mut stream = self
            .client
            .chat_stream(l.provider, l.model, key.as_ref(), req);
        let mut usage = None;
        let mut failure: Option<paperca_llm::Error> = None;
        let mut stopped = false;
        while let Some(ev) = stream.next().await {
            match ev {
                Ok(ev) => {
                    if let ChatEvent::Done { usage: u, .. } = &ev {
                        usage = Some(u.clone());
                    }
                    if on_event(&ev).is_break() {
                        stopped = true;
                        break;
                    }
                }
                Err(e) => {
                    failure = Some(e);
                    break;
                }
            }
        }
        drop(stream);
        let latency_ms = start.elapsed().as_millis() as u64;
        let error = match (&failure, stopped) {
            (Some(e), _) => Some(e.to_string()),
            (None, true) => Some("cancelled".to_string()),
            (None, false) => None,
        };
        self.record(l, latency_ms, usage.as_ref(), error);
        match failure {
            Some(e) => Err(e.into()),
            None => Ok(()),
        }
    }
}
