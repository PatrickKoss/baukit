use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use super::Permission;

/// The permissions that the rule of a route or a tool asked for when it let a caller in.
///
/// [`Caller::needed`](super::Caller::needed) returns them. Store them in the payload of a job that the
/// request starts, as a JSON list of texts, and give them to
/// `client_grant::recheck_started_job` before the job writes.
///
/// The list says what the start needed. It never says what the credential may still do, and holding
/// one gives no right.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(transparent)]
pub struct NeededPermissions(BTreeSet<String>);

impl NeededPermissions {
    pub(crate) fn of_rule(needed: &[Permission]) -> Option<Self> {
        Self::of_names(needed.iter().map(|needed| needed.as_str().to_owned()))
    }

    pub(crate) fn of_names(needed: impl IntoIterator<Item = String>) -> Option<Self> {
        let needed: BTreeSet<_> = needed.into_iter().collect();
        (!needed.is_empty()).then_some(Self(needed))
    }

    /// Returns the texts of the permissions, sorted.
    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(String::as_str)
    }
}
