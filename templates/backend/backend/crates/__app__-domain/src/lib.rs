use std::num::NonZeroUsize;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

pub mod limits;

/// Rows a sync pull returns when the client names no page size.
pub const DEFAULT_PULL_LIMIT: NonZeroUsize = NonZeroUsize::MIN.saturating_add(99);
/// The largest page a client may ask for.
pub const MAX_PULL_LIMIT: NonZeroUsize = NonZeroUsize::MIN.saturating_add(499);

/// The `(revision, id)` position a sync pull resumes after.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct SyncCursor {
    pub revision: i64,
    pub id: Uuid,
}

impl SyncCursor {
    /// A cursor that skips every row of `revision`, as a client that stored only a revision sends.
    #[must_use]
    pub const fn after_revision(revision: i64) -> Self {
        Self {
            revision,
            id: Uuid::max(),
        }
    }
}

/// One sync pull: resume after `after`, carry the resync pass horizon, return at most `limit` rows.
/// `device` names the pulling device; the cursor belongs to it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ItemPull {
    pub after: SyncCursor,
    pub horizon_revision: Option<i64>,
    pub limit: NonZeroUsize,
    pub device: Option<Uuid>,
}

/// An item's state at `revision`. `name` is `None` for a deleted item.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ItemChange {
    pub id: Uuid,
    pub revision: i64,
    pub name: Option<String>,
}

/// One page of changes, in `(revision, id)` order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ItemPullPage {
    pub changes: Vec<ItemChange>,
    pub next: SyncCursor,
    pub more: bool,
    pub horizon_revision: Option<i64>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Item {
    pub id: Uuid,
    pub owner_id: String,
    pub name: String,
}{% if context.worker %}

pub const ITEM_CREATED_JOB_TYPE: &str = "item.created";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ItemCreatedJob {
    pub item_id: Uuid,
}{% endif %}{% if context.auth_enabled %}

/// Internal application user mapped from a provider-neutral OIDC subject.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct InternalUser {
    pub id: Uuid,
    pub subject: String,
}{% endif %}

impl Item {
    pub fn new(
        id: Uuid,
        owner_id: impl Into<String>,
        name: impl Into<String>,
    ) -> Result<Self, DomainError> {
        let name = name.into();
        let name = name.trim();
        if name.is_empty() {
            return Err(DomainError::EmptyName);
        }
        limits::check_text("item.name", name)?;
        Ok(Self {
            id,
            owner_id: owner_id.into(),
            name: name.to_owned(),
        })
    }
}

#[derive(Clone, Debug, Error, Eq, PartialEq)]
pub enum DomainError {
    #[error("item name must not be empty")]
    EmptyName,
    #[error(transparent)]
    Limit(#[from] limits::LimitError),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn item_normalizes_its_name() -> Result<(), DomainError> {
        let id = Uuid::nil();
        assert_eq!(Item::new(id, "owner", "  first  ")?.name, "first");
        assert_eq!(Item::new(id, "owner", " "), Err(DomainError::EmptyName));
        Ok(())
    }
}
