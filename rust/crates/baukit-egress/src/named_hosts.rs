use std::{borrow::Cow, collections::BTreeSet, error::Error, sync::Arc};

use baukit_telemetry::MetricLabel;
use url::Url;

use crate::{
    AddressPolicy, EgressError, EgressOptions, EndpointOrigin,
    error::causes,
    host_allowlist::{HostEntry, normalize},
    metrics::{Destination, record_destination_info},
};

/// Stands for every host the client's options do not name.
pub(crate) const USER_CHOSEN: &str = "user-chosen";
/// Stands in the gauge for the hosts past [`MAX_INFO_HOSTS`].
const OTHER: &str = "other";
const MAX_INFO_HOSTS: usize = 20;

/// The hosts that telemetry may name, because the operator put them into the client's options.
#[derive(Clone)]
pub(crate) struct NamedHosts {
    entries: Arc<[HostEntry]>,
}

/// Replaces a cause whose text names a host the user chose.
#[derive(Debug, thiserror::Error)]
#[error("the cause names the destination host and is withheld")]
struct WithheldCause;

impl NamedHosts {
    /// Reads the names from `options` and lists them in the info gauge.
    pub(crate) fn register(destination: &Destination, options: &EgressOptions) -> Self {
        let entries = match options.policy() {
            AddressPolicy::OnlyEndpoint(endpoint) => match endpoint.origin() {
                EndpointOrigin::OperatorInternal => {
                    [HostEntry::Exact(endpoint.host().to_owned())].into()
                }
                EndpointOrigin::Tenant => Arc::default(),
            },
            _ => options
                .host_allowlist()
                .map_or_else(Arc::default, |allowlist| allowlist.entries().into()),
        };
        let hosts = Self { entries };
        for label in hosts.info_labels() {
            record_destination_info(destination, &label);
        }
        hosts
    }

    /// The operator's own text for the host of `url`: its name or the wildcard that covers it.
    pub(crate) fn name(&self, url: &Url) -> Option<Cow<'_, str>> {
        let host = normalize(url.host_str()?);
        let matching = |entry: &&HostEntry| entry.matches(&host);
        self.entries
            .iter()
            .filter(|entry| matches!(entry, HostEntry::Exact(_)))
            .find(matching)
            .or_else(|| self.entries.iter().find(matching))
            .map(HostEntry::label)
    }

    /// The host of `url` when neither telemetry nor errors may name it.
    pub(crate) fn hidden_host(&self, url: &Url) -> Option<String> {
        if self.name(url).is_some() {
            return None;
        }
        url.host_str().map(normalize)
    }

    fn info_labels(&self) -> Vec<MetricLabel> {
        let mut seen = BTreeSet::new();
        let labels: Vec<_> = self
            .entries
            .iter()
            .map(HostEntry::label)
            .filter(|label| seen.insert(label.clone()))
            .collect();
        if labels.is_empty() {
            return vec![MetricLabel::fixed(USER_CHOSEN)];
        }
        let overflow = (labels.len() > MAX_INFO_HOSTS).then(|| MetricLabel::fixed(OTHER));
        labels
            .into_iter()
            .take(MAX_INFO_HOSTS)
            .map(|label| MetricLabel::bounded(label.into_owned()))
            .chain(overflow)
            .collect()
    }
}

/// Drops the cause of a transport failure when a message in its chain contains `hidden_host`.
pub(crate) fn withhold_host(error: EgressError, hidden_host: Option<&str>) -> EgressError {
    match (error, hidden_host) {
        (EgressError::Transport(cause), Some(host)) if names_host(cause.as_ref(), host) => {
            EgressError::Transport(Box::new(WithheldCause))
        }
        (error, _) => error,
    }
}

fn names_host(cause: &(dyn Error + 'static), host: &str) -> bool {
    causes(cause).any(|cause| cause.to_string().to_ascii_lowercase().contains(host))
}
