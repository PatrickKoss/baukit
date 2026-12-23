use std::{borrow::Cow, env, str::FromStr};

use url::{Host, Url};

const WILDCARD_PREFIX: &str = "*.";
const MIN_WILDCARD_LABELS: usize = 2;

/// Environment variable with the [`HostAllowlist`] of every [`GuardedClient`](crate::GuardedClient)
/// in the process, including the clients other baukit crates build.
///
/// It restricts hosts and does not name them in telemetry: the list says what the
/// deployment permits, not whether the operator or a user chose the host of a request.
pub const ALLOWED_HOSTS_ENV: &str = "BAUKIT_EGRESS_ALLOWED_HOSTS";

/// Host names a guarded client may reach, from deployment config or fixed in code.
///
/// Entries are exact host names (`api.eu.posthog.com`) or a `*.` wildcard over
/// one registrable domain with at least two labels (`*.eu-central-1.amazonaws.com`).
/// A wildcard matches subdomains only, never the bare domain. Matching ignores
/// ASCII case and a trailing dot. IP literals never match, so the allowlist
/// decides by name and the [`AddressPolicy`](crate::AddressPolicy) still checks
/// every DNS answer.
///
/// An allowlist set with [`EgressOptions::with_host_allowlist`](crate::EgressOptions::with_host_allowlist)
/// also tells telemetry which hosts it may name, so never build one from a host
/// that a user typed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HostAllowlist {
    entries: Vec<HostEntry>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum HostEntry {
    Exact(String),
    Subdomains(String),
}

impl HostEntry {
    /// Returns whether the entry covers `name`, a [`normalize`]d host.
    pub(crate) fn matches(&self, name: &str) -> bool {
        match self {
            Self::Exact(host) => host == name,
            Self::Subdomains(domain) => name
                .strip_suffix(domain.as_str())
                .is_some_and(|prefix| prefix.len() > 1 && prefix.ends_with('.')),
        }
    }

    /// The entry as the operator writes it.
    pub(crate) fn label(&self) -> Cow<'_, str> {
        match self {
            Self::Exact(host) => Cow::Borrowed(host),
            Self::Subdomains(domain) => Cow::Owned(format!("{WILDCARD_PREFIX}{domain}")),
        }
    }
}

/// A rejected host allowlist. Messages omit the input.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum HostAllowlistError {
    /// The list held no entry.
    #[error("host allowlist must not be empty")]
    Empty,
    /// An entry was not a host name or a `*.` wildcard over one.
    #[error("host allowlist entries must be host names or *.domain wildcards")]
    InvalidEntry,
    /// A wildcard covered a top-level domain or a bare `*`.
    #[error("host allowlist wildcards must cover a domain with at least two labels")]
    WildcardTooBroad,
}

impl HostAllowlist {
    /// Parses entries separated by commas or whitespace.
    ///
    /// # Errors
    ///
    /// Returns [`HostAllowlistError::Empty`] for a list without entries,
    /// [`HostAllowlistError::WildcardTooBroad`] for `*` or `*.tld`, and
    /// [`HostAllowlistError::InvalidEntry`] for a URL, a port, an IP literal or
    /// a name that does not parse as a domain.
    pub fn parse(value: &str) -> Result<Self, HostAllowlistError> {
        let entries = value
            .split(|character: char| character == ',' || character.is_whitespace())
            .filter(|entry| !entry.is_empty())
            .map(parse_entry)
            .collect::<Result<Vec<_>, _>>()?;
        if entries.is_empty() {
            return Err(HostAllowlistError::Empty);
        }
        Ok(Self { entries })
    }

    /// Reads [`ALLOWED_HOSTS_ENV`]. An unset variable means no restriction; an
    /// empty or malformed one is an error, so a broken profile never opens egress.
    pub(crate) fn from_environment() -> Result<Option<Self>, HostAllowlistError> {
        env::var_os(ALLOWED_HOSTS_ENV)
            .map(|value| {
                value
                    .to_str()
                    .ok_or(HostAllowlistError::InvalidEntry)
                    .and_then(Self::parse)
            })
            .transpose()
    }

    /// Returns whether the URL's host is on the list.
    #[must_use]
    pub fn permits(&self, url: &Url) -> bool {
        let Some(Host::Domain(name)) = url.host() else {
            return false;
        };
        let name = normalize(name);
        self.entries.iter().any(|entry| entry.matches(&name))
    }

    pub(crate) fn entries(&self) -> &[HostEntry] {
        &self.entries
    }
}

impl FromStr for HostAllowlist {
    type Err = HostAllowlistError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value)
    }
}

fn parse_entry(entry: &str) -> Result<HostEntry, HostAllowlistError> {
    if entry == "*" {
        return Err(HostAllowlistError::WildcardTooBroad);
    }
    let (wildcard, name) = entry
        .strip_prefix(WILDCARD_PREFIX)
        .map_or((false, entry), |rest| (true, rest));
    let name = normalize(name);
    if !is_domain_name(&name) {
        return Err(HostAllowlistError::InvalidEntry);
    }
    if !wildcard {
        return Ok(HostEntry::Exact(name));
    }
    if name.split('.').count() < MIN_WILDCARD_LABELS {
        return Err(HostAllowlistError::WildcardTooBroad);
    }
    Ok(HostEntry::Subdomains(name))
}

pub(crate) fn normalize(name: &str) -> String {
    name.strip_suffix('.').unwrap_or(name).to_ascii_lowercase()
}

/// The normalized host of `url`, an IPv6 address without its brackets.
pub(crate) fn bare_host(url: &Url) -> Option<String> {
    url.host_str()
        .map(|host| normalize(host.trim_matches(['[', ']'])))
}

fn is_domain_name(name: &str) -> bool {
    let valid_labels = !name.is_empty()
        && name.split('.').all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .chars()
                    .all(|character| character.is_ascii_alphanumeric() || character == '-')
        });
    valid_labels && matches!(Host::parse(name), Ok(Host::Domain(_)))
}
