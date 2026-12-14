//! Refuses a missing or local address of PostgreSQL and Redis in a deployment.

use std::{
    collections::{BTreeMap, BTreeSet},
    net::IpAddr,
};

use config::{Value, ValueKind};
use url::Url;

use crate::{BaukitConfig, LiveSecret, ValidationError};

pub(crate) const DATABASE_URL: &str = "database.url";
const DATABASE_LISTEN_URL: &str = "database.listen_url";
pub(crate) const REDIS_URL: &str = "rate_limit.redis_url";
/// Query parameters that replace the host of a PostgreSQL URL in SQLx.
const HOST_PARAMETERS: [&str; 2] = ["host", "hostaddr"];

const MISSING: &str = "must be set outside local, unless `allow_outside_local` gives a reason";
const NO_REASON: &str = "`allow_outside_local` names it without a reason";
const LOCAL: &str =
    "must not point at this host outside local, unless `allow_outside_local` gives a reason";

/// Reports the backing services without an address, or with one on the same host.
///
/// `required` holds the paths this process cannot start without.
pub(crate) fn refused<T: Default>(
    loaded: &BaukitConfig<T>,
    merged: &Value,
    required: &BTreeSet<String>,
    reasons: &BTreeMap<String, String>,
) -> Vec<ValidationError> {
    if loaded.environment == crate::Environment::Local {
        return Vec::new();
    }
    let database = loaded.database.as_ref();
    let addresses = [
        (
            DATABASE_URL,
            database.map(|database| &database.url),
            postgres_is_local as fn(&str) -> bool,
        ),
        (
            DATABASE_LISTEN_URL,
            database.and_then(|database| database.listen_url.as_ref()),
            postgres_is_local,
        ),
        (
            REDIS_URL,
            Some(&loaded.rate_limit.redis_url),
            redis_is_local,
        ),
    ];
    addresses
        .into_iter()
        .filter_map(|(path, url, is_local)| {
            let message = if is_set(merged, path) {
                is_reachable_only_here(url?, is_local).then_some(LOCAL)
            } else {
                let needed =
                    required.contains(path) || (path == DATABASE_URL && database.is_some());
                needed.then_some(MISSING)
            }?;
            let message = match reasons.get(path) {
                Some(reason) if !reason.trim().is_empty() => return None,
                Some(_) => NO_REASON,
                None => message,
            };
            Some(ValidationError::new(path, message))
        })
        .collect()
}

/// A blank URL is an error in every environment, so validation reports it.
fn is_reachable_only_here(url: &LiveSecret, is_local: fn(&str) -> bool) -> bool {
    let url = url.current();
    !url.expose().trim().is_empty() && is_local(url.expose())
}

/// The URL fields have a default on localhost, so only the sources tell whether one is set.
fn is_set(merged: &Value, path: &str) -> bool {
    path.split('.')
        .try_fold(merged, |value, key| match &value.kind {
            ValueKind::Table(table) => table.get(key),
            _ => None,
        })
        .is_some_and(|value| value.kind != ValueKind::Nil)
}

fn postgres_is_local(url: &str) -> bool {
    let parameters: Vec<String> = Url::parse(url)
        .map(|url| {
            url.query_pairs()
                .filter(|(key, _)| HOST_PARAMETERS.contains(&&**key))
                .map(|(_, host)| host.into_owned())
                .collect()
        })
        .unwrap_or_default();
    match parameters.last() {
        Some(host) => host_is_local(host),
        None => hosts_of(url).any(host_is_local),
    }
}

fn redis_is_local(url: &str) -> bool {
    !is_unix_socket(url) && hosts_of(url).any(host_is_local)
}

fn is_unix_socket(url: &str) -> bool {
    url.split_once("://")
        .is_some_and(|(scheme, _)| scheme.ends_with("unix"))
}

/// Works on the text, because `Url` cannot parse the host list of a Sentinel URL.
fn hosts_of(url: &str) -> impl Iterator<Item = &str> {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let hosts = authority
        .rsplit_once('@')
        .map_or(authority, |(_, hosts)| hosts);
    hosts.split(',').map(without_port)
}

fn without_port(host: &str) -> &str {
    match host.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or(rest),
        None => host.split(':').next().unwrap_or(host),
    }
}

fn host_is_local(host: &str) -> bool {
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if let Ok(address) = host.parse::<IpAddr>() {
        let address = address.to_canonical();
        return address.is_loopback() || address.is_unspecified();
    }
    host.is_empty() || host == "localhost" || host.ends_with(".localhost")
}
