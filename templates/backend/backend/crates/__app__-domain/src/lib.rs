use std::num::NonZeroUsize;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

pub mod limits;

/// Rows a sync pull returns when the client names no page size.
pub const DEFAULT_PULL_LIMIT: NonZeroUsize = NonZeroUsize::MIN.saturating_add(99);
/// The largest page a client may ask for.
pub const MAX_PULL_LIMIT: NonZeroUsize = NonZeroUsize::MIN.saturating_add(499);

/// The page size of a sync pull, or `None` when the client asks for no rows or too many.
#[must_use]
pub fn pull_limit(requested: Option<usize>) -> Option<NonZeroUsize> {
    let Some(requested) = requested else {
        return Some(DEFAULT_PULL_LIMIT);
    };
    NonZeroUsize::new(requested).filter(|limit| *limit <= MAX_PULL_LIMIT)
}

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
        let sent = name.into();
        let name = sent.trim();
        if name.is_empty() {
            return Err(DomainError::EmptyName);
        }
        limits::check_sent_text("item.name", &sent)?;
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

    #[test]
    fn padding_counts_toward_the_longest_name() -> Result<(), Box<dyn std::error::Error>> {
        let longest = limits::limits_policy()?.text.max_characters;
        let padded = |length: usize| format!("{:<length$}", "x");
        assert_eq!(Item::new(Uuid::nil(), "owner", padded(longest))?.name, "x");
        assert!(matches!(
            Item::new(Uuid::nil(), "owner", padded(longest + 1)),
            Err(DomainError::Limit(limits::LimitError::Exceeded { .. }))
        ));
        Ok(())
    }

    #[test]
    fn item_names_with_a_nul_character_are_invalid() {
        for name in ["\0", "a\0b", " a\0 "] {
            assert!(matches!(
                Item::new(Uuid::nil(), "owner", name),
                Err(DomainError::Limit(limits::LimitError::NulCharacter {
                    field: "item.name",
                    ..
                }))
            ));
        }
    }
}
{% if context.quality_strict %}
#[cfg(kani)]
mod proofs {
    use super::*;

    /// K-01: a pull returns 1 to `MAX_PULL_LIMIT` rows, and exactly what the client asked for.
    /// Bounds: none, loop-free code over every `Option<usize>`.
    /// Guards: {{ context.app_crate }}_domain::pull_limit
    /// Mutant: crates/{{ context.app_name }}-domain/src/lib.rs: `*limit <= MAX_PULL_LIMIT` -> `*limit < MAX_PULL_LIMIT`
    #[kani::proof]
    fn pull_limit_stays_in_range() {
        let requested: Option<usize> = kani::any();
        let limit = pull_limit(requested);
        kani::cover!(requested.is_some() && limit.is_some());
        kani::cover!(limit.is_none());
        match (requested, limit) {
            (None, limit) => assert!(limit == Some(DEFAULT_PULL_LIMIT)),
            (Some(rows), Some(limit)) => assert!(rows == limit.get() && limit <= MAX_PULL_LIMIT),
            (Some(rows), None) => assert!(rows == 0 || rows > MAX_PULL_LIMIT.get()),
        }
    }
}
{% endif %}