//! Provider registry: data, not code (DESIGN §11.3).

use crate::error::{Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const BUNDLED: &str = include_str!("providers.toml");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    OpenaiChat,
    /// TODO(M1): not implemented in M0.
    AnthropicMessages,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Endpoint {
    pub protocol: Protocol,
    pub base_url: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Quirks {
    /// "always", "always_with_tools", "follows_upstream"; informational.
    pub reasoning_passback: Option<String>,
    pub sse_comment_lines: bool,
    pub thinking_always_on: bool,
    pub max_tokens_includes_thinking: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BillingKind {
    Metered,
    Subscription,
    #[default]
    Local,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Billing {
    pub kind: BillingKind,
    pub peak_hours_cn: Vec<String>,
    pub windows: Vec<String>,
}

/// Whether a provider's models take image input. Model lists carry no such flag, so this is
/// per provider: `Unknown` sends the picture and lets the provider say no.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageInput {
    Yes,
    No,
    #[default]
    Unknown,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Provider {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub key_hint: Option<String>,
    #[serde(default = "yes")]
    pub requires_key: bool,
    #[serde(default)]
    pub models_endpoint: Option<String>,
    pub endpoints: Vec<Endpoint>,
    /// Header templates; `{version}` and `{session_id}` are substituted per request.
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub quirks: Quirks,
    #[serde(default)]
    pub billing: Billing,
    #[serde(default)]
    pub image_input: ImageInput,
    /// Model ids to offer instead of asking `/models` (a user-added provider's own list).
    #[serde(default)]
    pub models: Vec<String>,
}

impl Provider {
    /// A user-supplied "custom OpenAI-compatible" provider.
    pub fn custom_openai(
        id: impl Into<String>,
        name: impl Into<String>,
        base_url: impl Into<String>,
        requires_key: bool,
    ) -> Self {
        Provider {
            id: id.into(),
            name: name.into(),
            key_hint: None,
            requires_key,
            models_endpoint: None,
            endpoints: vec![Endpoint {
                protocol: Protocol::OpenaiChat,
                base_url: base_url.into(),
            }],
            headers: BTreeMap::new(),
            quirks: Quirks::default(),
            billing: Billing::default(),
            image_input: ImageInput::Unknown,
            models: Vec::new(),
        }
    }

    pub fn endpoint(&self, protocol: Protocol) -> Option<&Endpoint> {
        self.endpoints.iter().find(|e| e.protocol == protocol)
    }

    /// URL for listing models: explicit `models_endpoint`, else `<openai base>/models`.
    pub fn models_url(&self) -> Option<String> {
        self.models_endpoint.clone().or_else(|| {
            self.endpoint(Protocol::OpenaiChat)
                .map(|e| format!("{}/models", e.base_url.trim_end_matches('/')))
        })
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Registry {
    #[serde(rename = "provider", default)]
    providers: Vec<Provider>,
    /// Ids of the user-added providers among `providers` (not part of the TOML).
    #[serde(skip)]
    custom: std::collections::BTreeSet<String>,
}

impl Registry {
    pub fn bundled() -> Result<Self> {
        Self::from_toml(BUNDLED)
    }

    pub fn from_toml(s: &str) -> Result<Self> {
        let r: Registry = toml::from_str(s).map_err(|e| Error::Registry(e.to_string()))?;
        let mut seen = std::collections::BTreeSet::new();
        for p in &r.providers {
            if !seen.insert(&p.id) {
                return Err(Error::Registry(format!("duplicate provider id {}", p.id)));
            }
        }
        Ok(r)
    }

    pub fn providers(&self) -> &[Provider] {
        &self.providers
    }

    pub fn get(&self, id: &str) -> Option<&Provider> {
        self.providers.iter().find(|p| p.id == id)
    }

    /// Add (or replace by id) a provider, e.g. a user custom one.
    pub fn add(&mut self, provider: Provider) {
        self.providers.retain(|p| p.id != provider.id);
        self.providers.push(provider);
    }

    /// Whether `id` is a user-added provider (see [`Registry::set_custom`]).
    pub fn is_custom(&self, id: &str) -> bool {
        self.custom.contains(id)
    }

    /// Make `custom` the user-added providers: the previous ones are dropped, the built-in
    /// ones stay. A custom id that is already a built-in one is refused.
    pub fn set_custom(&mut self, custom: Vec<Provider>) -> Result<()> {
        let mut seen = std::collections::BTreeSet::new();
        for p in &custom {
            let builtin = self.providers.iter().any(|b| b.id == p.id && !self.custom.contains(&b.id));
            if builtin || !seen.insert(p.id.clone()) {
                return Err(Error::Registry(format!("duplicate provider id {}", p.id)));
            }
        }
        let old = std::mem::take(&mut self.custom);
        self.providers.retain(|p| !old.contains(&p.id));
        self.custom = seen;
        self.providers.extend(custom);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_parses() {
        let r = Registry::bundled().unwrap();
        for id in ["deepseek", "minimax-cn", "minimax-intl", "opencode-go", "local"] {
            assert!(r.get(id).is_some(), "{id}");
        }
        let oc = r.get("opencode-go").unwrap();
        assert_eq!(
            oc.endpoint(Protocol::OpenaiChat).unwrap().base_url,
            "https://opencode.ai/inference/go/openai/v1"
        );
        assert_eq!(
            oc.models_url().unwrap(),
            "https://opencode.ai/inference/go/v1/models"
        );
        assert_eq!(oc.headers["User-Agent"], "paperca/{version}");
        let ds = r.get("deepseek").unwrap();
        assert_eq!(ds.billing.kind, BillingKind::Metered);
        assert!(ds.quirks.sse_comment_lines);
        assert!(!r.get("local").unwrap().requires_key);
        assert_eq!(r.get("minimax-cn").unwrap().key_hint.as_deref(), Some("sk-cp-"));
    }

    #[test]
    fn custom_providers_merge_with_builtin_and_replace() {
        let mut r = Registry::bundled().unwrap();
        let n = r.providers().len();
        let mk = |id: &str, base: &str| Provider::custom_openai(id, id, base, true);
        r.set_custom(vec![mk("custom-aaaaaaaa", "http://a/v1"), mk("custom-bbbbbbbb", "http://b/v1/")]).unwrap();
        assert_eq!(r.providers().len(), n + 2);
        assert!(r.is_custom("custom-aaaaaaaa") && !r.is_custom("deepseek"));
        assert_eq!(r.get("custom-bbbbbbbb").unwrap().models_url().unwrap(), "http://b/v1/models");
        // a second call replaces the custom set only
        r.set_custom(vec![mk("custom-bbbbbbbb", "http://c/v1")]).unwrap();
        assert_eq!(r.providers().len(), n + 1);
        assert!(r.get("custom-aaaaaaaa").is_none() && r.get("deepseek").is_some());
        assert_eq!(r.get("custom-bbbbbbbb").unwrap().endpoint(Protocol::OpenaiChat).unwrap().base_url, "http://c/v1");
        // a built-in id or a repeated id is refused and nothing changes
        assert!(r.set_custom(vec![mk("deepseek", "http://x/v1")]).is_err());
        assert!(r.set_custom(vec![mk("custom-1", "http://x"), mk("custom-1", "http://y")]).is_err());
        assert_eq!(r.providers().len(), n + 1);
        r.set_custom(vec![]).unwrap();
        assert_eq!(r.providers().len(), n);
    }

    #[test]
    fn custom_provider() {
        let mut r = Registry::bundled().unwrap();
        r.add(Provider::custom_openai("mine", "Mine", "http://x/v1/", true));
        assert_eq!(r.get("mine").unwrap().models_url().unwrap(), "http://x/v1/models");
    }
}
