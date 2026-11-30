//! User-added OpenAI-compatible providers (settings, 供应商): a self-hosted gateway, a
//! third-party relay. Everything but the key is in the database (`custom_providers`); the key
//! is `CUSTOM_<ID>_API_KEY` in the `.env` file like any other provider's. Once saved, such a
//! provider is in the registry next to the built-in ones, so model choice, roles,
//! `list_models` and `test_connection` treat it the same.

use crate::{Core, Error, ModelEntry, Result, TestResult, msg};
use paperca_llm::{Client, ImageInput, Provider, Registry, Secret};
use paperca_store::{CustomProviderRow, Role};
use serde::{Deserialize, Serialize};
use std::hash::{BuildHasher, Hasher};
use std::time::Instant;

#[cfg(test)]
mod tests;

/// A user-added provider as the settings show it (never the key).
#[derive(Debug, Clone, Serialize)]
pub struct CustomProviderInfo {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub requires_key: bool,
    /// `yes`, `no` or `unknown`.
    pub image_input: String,
    pub models: Vec<String>,
    pub has_key: bool,
}

/// What the add / edit form sends. `id` is absent for a new provider; `api_key` blank keeps
/// the saved key (editing) or saves none (a gateway that needs no key).
#[derive(Debug, Clone, Deserialize)]
pub struct CustomProviderInput {
    pub id: Option<String>,
    pub name: String,
    pub base_url: String,
    pub requires_key: bool,
    pub image_input: String,
    pub models: Vec<String>,
    pub api_key: Option<String>,
}

fn image_input(s: &str) -> Result<ImageInput> {
    match s {
        "yes" => Ok(ImageInput::Yes),
        "no" => Ok(ImageInput::No),
        "unknown" => Ok(ImageInput::Unknown),
        other => Err(msg(format!("image_input must be yes, no or unknown, not {other}"))),
    }
}

/// `https://host/v1/` → `https://host/v1`; errs when it is not an http(s) address.
fn clean_base_url(s: &str) -> Result<String> {
    let s = s.trim().trim_end_matches('/');
    let rest = s.strip_prefix("https://").or_else(|| s.strip_prefix("http://"));
    match rest {
        Some(r) if !r.is_empty() && !s.contains(char::is_whitespace) => Ok(s.to_string()),
        _ => Err(msg("base URL must be an http:// or https:// address")),
    }
}

fn provider_of(r: &CustomProviderRow) -> Result<Provider> {
    let mut p = Provider::custom_openai(&r.id, &r.name, &r.base_url, r.requires_key);
    p.image_input = image_input(&r.image_input)?;
    p.models = r.models.clone();
    Ok(p)
}

/// `custom-` and 8 hex digits from the process's random hasher seed and the clock.
fn new_id() -> String {
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
    format!("custom-{:08x}", h.finish() as u32)
}

/// A throwaway client for one provider that is not (or not yet) in the registry.
fn probe_client(base_url: &str, requires_key: bool) -> Result<Client> {
    let mut reg = Registry::default();
    reg.add(Provider::custom_openai("probe", "probe", clean_base_url(base_url)?, requires_key));
    Ok(Client::new(reg))
}

impl Core {
    /// Load the saved providers into the registry, replacing what was there. A row that no
    /// longer parses is skipped (and logged) instead of taking the others down.
    pub(crate) fn refresh_custom_providers(&self) -> Result<()> {
        let mut ps = Vec::new();
        for r in self.store.custom_providers().list()? {
            match provider_of(&r) {
                Ok(p) => ps.push(p),
                Err(e) => tracing::warn!("custom provider {} skipped: {e}", r.id),
            }
        }
        self.gw.client.set_custom_providers(ps)?;
        Ok(())
    }

    pub fn list_custom_providers(&self) -> Result<Vec<CustomProviderInfo>> {
        Ok(self
            .store
            .custom_providers()
            .list()?
            .into_iter()
            .map(|r| CustomProviderInfo {
                has_key: self.gw.keys.has(&r.id).unwrap_or(false),
                id: r.id,
                name: r.name,
                base_url: r.base_url,
                requires_key: r.requires_key,
                image_input: r.image_input,
                models: r.models,
            })
            .collect())
    }

    /// Add (no `id`) or change (`id` of an existing one) a provider; the key goes to `.env`.
    pub fn save_custom_provider(&self, input: CustomProviderInput) -> Result<CustomProviderInfo> {
        let name = input.name.trim();
        if name.is_empty() {
            return Err(msg("name is empty"));
        }
        image_input(&input.image_input)?;
        let mut models: Vec<String> = Vec::new();
        for m in input.models.iter().map(|m| m.trim()).filter(|m| !m.is_empty()) {
            if !models.iter().any(|x| x == m) {
                models.push(m.to_string());
            }
        }
        let mut row = CustomProviderRow {
            id: String::new(),
            name: name.to_string(),
            base_url: clean_base_url(&input.base_url)?,
            requires_key: input.requires_key,
            image_input: input.image_input.clone(),
            models,
        };
        let store = self.store.custom_providers();
        match &input.id {
            Some(id) => {
                if store.get(id)?.is_none() {
                    return Err(msg(format!("unknown custom provider: {id}")));
                }
                row.id = id.clone();
                store.update(&row)?;
            }
            None => {
                row.id = loop {
                    let id = new_id();
                    if self.gw.client.registry().get(&id).is_none() {
                        break id;
                    }
                };
                store.insert(&row)?;
            }
        }
        if let Some(key) = input.api_key.as_deref().map(str::trim).filter(|k| !k.is_empty()) {
            self.gw.keys.set(&row.id, &Secret::new(key))?;
        }
        self.refresh_custom_providers()?;
        Ok(self
            .list_custom_providers()?
            .into_iter()
            .find(|p| p.id == row.id)
            .expect("the provider was just saved"))
    }

    /// Remove a user-added provider and its key. Refused while a model role uses it.
    pub fn delete_custom_provider(&self, id: &str) -> Result<()> {
        if self.store.custom_providers().get(id)?.is_none() {
            return Err(msg(format!("unknown custom provider: {id}")));
        }
        for role in Role::ALL {
            if self.model_role(role)?.is_some_and(|c| c.provider_id == id) {
                return Err(msg(format!("the {} role still uses this provider; choose another model for it first", role.as_str())));
            }
        }
        self.gw.keys.delete(id)?;
        self.store.custom_providers().delete(id)?;
        self.refresh_custom_providers()
    }

    /// The key to try with: the one typed in the form, else the saved one of provider `id`.
    fn probe_key(&self, id: Option<&str>, typed: Option<&str>) -> Result<Option<Secret>> {
        match typed.map(str::trim).filter(|k| !k.is_empty()) {
            Some(k) => Ok(Some(Secret::new(k))),
            None => match id {
                Some(id) => Ok(self.gw.keys.get(id)?),
                None => Ok(None),
            },
        }
    }

    /// `GET <base_url>/models` for the add / edit form, before anything is saved. Always asks
    /// the server (a saved model list is not used), and shows its error.
    pub async fn fetch_custom_models(
        &self,
        id: Option<&str>,
        base_url: &str,
        requires_key: bool,
        api_key: Option<&str>,
    ) -> Result<Vec<ModelEntry>> {
        let client = probe_client(base_url, requires_key)?;
        let key = self.probe_key(id, api_key)?;
        let mut models = client.list_models("probe", key.as_ref()).await?;
        models.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(models.into_iter().map(Into::into).collect())
    }

    /// The minimal round trip of `test_connection` for the form, before anything is saved.
    /// Not recorded in `llm_calls`: no provider exists yet to record it against.
    pub async fn probe_custom_provider(
        &self,
        id: Option<&str>,
        base_url: &str,
        requires_key: bool,
        api_key: Option<&str>,
        model: &str,
    ) -> Result<TestResult> {
        if model.trim().is_empty() {
            return Err(msg("model is empty"));
        }
        let client = probe_client(base_url, requires_key)?;
        let key = self.probe_key(id, api_key)?;
        let start = Instant::now();
        let res = client.test_connection("probe", key.as_ref(), model.trim()).await;
        let latency_ms = start.elapsed().as_millis() as u64;
        let error = match res {
            Ok(t) if t.got_text => None,
            Ok(_) => Some("the model returned no text".to_string()),
            Err(e) => Some(Error::from(e).to_string()),
        };
        Ok(TestResult { ok: error.is_none(), latency_ms, error })
    }
}
