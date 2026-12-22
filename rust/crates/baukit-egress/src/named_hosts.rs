use std::{borrow::Cow, collections::BTreeSet, error::Error, sync::Arc};

use baukit_telemetry::MetricLabel;
use url::{Host, Url};

use crate::{
    AddressPolicy, EgressError, EgressOptions, EndpointOrigin,
    error::causes,
    host_allowlist::{HostEntry, bare_host},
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
        let hosts = Self {
            entries: entries(options).into(),
        };
        for label in hosts.info_labels() {
            record_destination_info(destination, &label);
        }
        hosts
    }

    /// The operator's own text for the host of `url`: its name or the wildcard that covers it.
    pub(crate) fn name(&self, url: &Url) -> Option<Cow<'_, str>> {
        let host = bare_host(url)?;
        let matching = |entry: &&HostEntry| entry.matches(&host);
        self.entries
            .iter()
            .filter(|entry| matches!(entry, HostEntry::Exact(_)))
            .find(matching)
            .or_else(|| self.entries.iter().find(matching))
            .map(HostEntry::label)
    }

    /// The host of `url` when neither telemetry nor errors may name it.
    pub(crate) fn hidden_host(&self, url: &Url) -> Option<HiddenHost> {
        if self.name(url).is_some() {
            return None;
        }
        HiddenHost::of(url)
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

fn entries(options: &EgressOptions) -> Vec<HostEntry> {
    let configured = match options.policy() {
        AddressPolicy::OnlyEndpoint(endpoint) => match endpoint.origin() {
            EndpointOrigin::OperatorInternal => {
                let host = endpoint.host().trim_matches(['[', ']']);
                vec![HostEntry::Exact(host.to_owned())]
            }
            EndpointOrigin::Tenant => return Vec::new(),
        },
        _ => options
            .host_allowlist()
            .map_or_else(Vec::new, |allowlist| allowlist.entries().to_vec()),
    };
    let named = options.named_hosts().iter().cloned().map(HostEntry::Exact);
    configured.into_iter().chain(named).collect()
}

/// A host the user chose, in every spelling a library message may use.
pub(crate) struct HiddenHost {
    spellings: Vec<String>,
}

impl HiddenHost {
    fn of(url: &Url) -> Option<Self> {
        let mut spellings = vec![bare_host(url)?];
        if let Some(Host::Ipv6(address)) = url.host() {
            spellings.extend([address.to_string(), address.to_canonical().to_string()]);
        }
        Some(Self { spellings })
    }

    fn is_in(&self, cause: &(dyn Error + 'static)) -> bool {
        causes(cause).any(|cause| {
            let message = cause.to_string().to_ascii_lowercase();
            self.spellings
                .iter()
                .any(|spelling| message.contains(spelling))
        })
    }
}

/// Drops the cause of a transport failure when a message in its chain contains `hidden_host`.
pub(crate) fn withhold_host(error: EgressError, hidden_host: Option<&HiddenHost>) -> EgressError {
    match (error, hidden_host) {
        (EgressError::Transport(cause), Some(host)) if host.is_in(cause.as_ref()) => {
            EgressError::Transport(Box::new(WithheldCause))
        }
        (error, _) => error,
    }
}
