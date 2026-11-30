//! Model roles: which provider/model serves `agent`, `bulk` and `local` work.

use crate::{Result, Store};
use serde::{Deserialize, Serialize};

/// A named job a model performs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Interactive agent / reasoning model.
    Agent,
    /// High-volume extraction and classification.
    Bulk,
    /// On-device model.
    Local,
}

impl Role {
    pub const ALL: [Role; 3] = [Role::Agent, Role::Bulk, Role::Local];

    pub fn as_str(self) -> &'static str {
        match self {
            Role::Agent => "agent",
            Role::Bulk => "bulk",
            Role::Local => "local",
        }
    }
}

/// Provider + model assigned to a role.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelChoice {
    pub provider_id: String,
    pub model: String,
}

/// Handle over role assignments (stored as settings `model_role.<role>`).
pub struct ModelRoles<'a> {
    pub(crate) store: &'a Store,
}

impl ModelRoles<'_> {
    fn key(role: Role) -> String {
        format!("model_role.{}", role.as_str())
    }

    pub fn get(&self, role: Role) -> Result<Option<ModelChoice>> {
        self.store.settings().get(&Self::key(role))
    }

    pub fn set(&self, role: Role, choice: &ModelChoice) -> Result<()> {
        self.store.settings().set(&Self::key(role), choice)
    }

    pub fn clear(&self, role: Role) -> Result<()> {
        self.store.settings().delete(&Self::key(role))
    }

    /// All roles with their (possibly unset) assignment.
    pub fn all(&self) -> Result<Vec<(Role, Option<ModelChoice>)>> {
        Role::ALL.iter().map(|&r| Ok((r, self.get(r)?))).collect()
    }
}
