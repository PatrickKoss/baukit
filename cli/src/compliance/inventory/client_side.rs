//! Finds the outside parties that the web and mobile apps reach without the backend: vendor SDKs
//! in their dependencies, and the origins their Content Security Policy allows.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::Path,
};

use anyhow::{Context, Result};
use regex::Regex;
use serde::Deserialize;

use super::{
    INVENTORY_PATH, Problem,
    model::{Destination, Inventory, Side},
    recipients::{KnownRecipient, covers_host},
};
use crate::identity::uncommented;

const PACKAGE_FILES: [&str; 2] = ["web/package.json", "mobile/package.json"];

/// Where the apps list the origins of their Content Security Policy.
const ORIGIN_FILES: [&str; 2] = ["web/csp/origins.ts", "mobile/src/csp/origins.ts"];

/// The policy slots every generated app has. They hold the product's own servers, or stay empty.
const STANDARD_SLOTS: [&str; 6] = [
    "API_URL",
    "OIDC_ISSUER",
    "LOCAL_OIDC_ISSUER",
    "MEDIA_ORIGIN",
    "POSTHOG_HOST",
    "SUITE_HUB_API_URL",
];

const PUBLIC_PREFIX: &str = "EXPO_PUBLIC_";
const LOCAL_HOSTS: [&str; 3] = ["localhost", "127.0.0.1", "[::1]"];
const FILE_EXTENSIONS: [&str; 12] = [
    "css", "cts", "html", "js", "json", "mjs", "mts", "png", "svg", "ts", "tsx", "txt",
];

pub(super) fn problems(
    root: &Path,
    inventory: &Inventory,
    catalog: &[KnownRecipient],
) -> Result<Vec<Problem>> {
    let entries: Vec<&Destination> = inventory
        .egress
        .values()
        .filter(|entry| entry.side == Side::Client)
        .collect();
    let mut problems = Vec::new();
    for file in PACKAGE_FILES {
        if let Some(text) = read_optional(root, file)? {
            let packages =
                dependencies(&text).with_context(|| format!("failed to parse {file}"))?;
            problems.extend(package_problems(file, &packages, &entries, catalog));
        }
    }
    for file in ORIGIN_FILES {
        if let Some(text) = read_optional(root, file)? {
            problems.extend(origin_problems(file, &text, &entries, catalog)?);
        }
    }
    Ok(problems)
}

fn read_optional(root: &Path, file: &str) -> Result<Option<String>> {
    match fs::read_to_string(root.join(file)) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("failed to read {file}")),
    }
}

#[derive(Deserialize)]
struct PackageFile {
    #[serde(default)]
    dependencies: BTreeMap<String, serde_json::Value>,
}

fn dependencies(text: &str) -> serde_json::Result<Vec<String>> {
    let package: PackageFile = serde_json::from_str(text)?;
    let mut names = Vec::new();
    for (name, spec) in package.dependencies {
        names.push(name);
        if let Some(target) = spec.as_str().and_then(npm_alias_target) {
            names.push(target.to_owned());
        }
    }
    Ok(names)
}

fn npm_alias_target(spec: &str) -> Option<&str> {
    let target = spec.strip_prefix("npm:")?;
    let name = match target.strip_prefix('@') {
        Some(scoped) => scoped
            .find('@')
            .and_then(|index| target.get(..index + 1))
            .unwrap_or(target),
        None => target.split_once('@').map_or(target, |(name, _)| name),
    };
    (!name.is_empty()).then_some(name)
}

fn package_problems(
    file: &str,
    packages: &[String],
    entries: &[&Destination],
    catalog: &[KnownRecipient],
) -> Vec<Problem> {
    let mut problems = Vec::new();
    for known in catalog {
        let declared = entries
            .iter()
            .any(|entry| entry.recipient_id.as_deref() == Some(&known.id));
        let used = packages.iter().find(|package| known.owns_package(package));
        if let (false, Some(package)) = (declared, used) {
            problems.push(Problem::new(
                INVENTORY_PATH,
                format!(
                    "{file} depends on `{package}`, which sends data from the app to {}; declare it in an [egress.<name>] entry with `side = \"client\"` and `recipient_id = \"{}\"`",
                    known.name, known.id
                ),
            ));
        }
    }
    problems
}

fn origin_problems(
    file: &str,
    source: &str,
    entries: &[&Destination],
    catalog: &[KnownRecipient],
) -> Result<Vec<Problem>> {
    let origins = Origins::read(&uncommented(source, false))?;
    let mut problems = Vec::new();
    for host in &origins.hosts {
        if !entries
            .iter()
            .any(|entry| declares_host(entry, host, catalog))
        {
            problems.push(Problem::new(
                INVENTORY_PATH,
                format!(
                    "{file} allows `{host}`; {}",
                    missing_host_advice(host, catalog)
                ),
            ));
        }
    }
    for slot in &origins.slots {
        if !entries
            .iter()
            .any(|entry| entry.config.as_deref() == Some(slot))
        {
            problems.push(Problem::new(
                INVENTORY_PATH,
                format!(
                    "{file} allows the origin in `{slot}`; declare who answers there in an [egress.<name>] entry with `side = \"client\"` and `config = \"{slot}\"`"
                ),
            ));
        }
    }
    for host in &origins.computed {
        problems.push(Problem::new(
            file,
            format!(
                "the host `{host}` is put together at run time, so no check can compare it with [egress]; write each origin out or read it from one policy slot"
            ),
        ));
    }
    Ok(problems)
}

fn declares_host(entry: &Destination, host: &str, catalog: &[KnownRecipient]) -> bool {
    covers_host(&entry.hosts, host)
        || catalog
            .iter()
            .any(|known| entry.recipient_id.as_deref() == Some(&known.id) && known.owns_host(host))
}

fn missing_host_advice(host: &str, catalog: &[KnownRecipient]) -> String {
    let key = match catalog.iter().find(|known| known.owns_host(host)) {
        Some(known) => format!("recipient_id = \"{}\"", known.id),
        None => format!("hosts = [\"{host}\"]"),
    };
    format!(
        "declare who answers there in an [egress.<name>] entry with `side = \"client\"` and `{key}`"
    )
}

/// The origins a policy file names, without its own servers and the local ones.
#[derive(Debug, Default, PartialEq, Eq)]
struct Origins {
    hosts: BTreeSet<String>,
    slots: BTreeSet<String>,
    computed: BTreeSet<String>,
}

impl Origins {
    fn read(code: &str) -> Result<Self> {
        let mut origins = Self::default();
        let slot =
            Regex::new(r#"(?:policySlot\(\s*['"`]|['"`]EXPO_PUBLIC_)([A-Z][A-Z0-9_]*)['"`]"#)?;
        for captures in slot.captures_iter(code) {
            let (_, [name]) = captures.extract();
            let name = name.strip_prefix(PUBLIC_PREFIX).unwrap_or(name);
            if !STANDARD_SLOTS.contains(&name) {
                origins.slots.insert(name.to_owned());
            }
        }
        let url = Regex::new(r#"['"`](?:https?|wss?)://([^'"`/\s]*)"#)?;
        for captures in url.captures_iter(code) {
            let (_, [authority]) = captures.extract();
            origins.add_host(authority);
        }
        let bare = Regex::new(r#"['"`]((?:[a-z0-9-]+\.)+([a-z]{2,}))['"`]"#)?;
        for captures in bare.captures_iter(code) {
            let (_, [host, last]) = captures.extract();
            if !FILE_EXTENSIONS.contains(&last) {
                origins.add_host(host);
            }
        }
        Ok(origins)
    }

    fn add_host(&mut self, authority: &str) {
        let host = match authority.rsplit_once(':') {
            Some((host, port)) if port.chars().all(|digit| digit.is_ascii_digit()) => host,
            _ => authority,
        };
        if LOCAL_HOSTS.contains(&host) {
            return;
        }
        if authority.contains("${") || authority.is_empty() {
            self.computed.insert(authority.to_owned());
        } else {
            self.hosts.insert(host.to_ascii_lowercase());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn origins(hosts: &[&str], slots: &[&str], computed: &[&str]) -> Origins {
        let set = |values: &[&str]| values.iter().map(|value| (*value).to_owned()).collect();
        Origins {
            hosts: set(hosts),
            slots: set(slots),
            computed: set(computed),
        }
    }

    #[test]
    fn the_own_servers_and_local_hosts_are_no_outside_party() -> Result<()> {
        let source = r"
import { x } from './vite-plugin.ts';
const file = 'csp-template.txt';
const LOCAL = `http://localhost:8081/realms/${NAME}`;
const origins = {
  api: policySlot('API_URL'),
  media: originOf(configured(env, 'EXPO_PUBLIC_MEDIA_ORIGIN')),
  socket: 'ws://127.0.0.1:4000',
};
";
        assert_eq!(Origins::read(source)?, Origins::default());
        Ok(())
    }

    #[test]
    fn hosts_slots_and_computed_hosts_are_read_apart() -> Result<()> {
        let source = r#"
const origins = {
  vendorConnect: [policySlot('CLERK_PUBLISHABLE_KEY'), "https://API.vendor.example:8443/v1"],
  vendorImages: [originOf(configured(env, 'EXPO_PUBLIC_IMAGE_URL') ?? 'img.vendor.example')],
  vendorFrames: [`https://${region}.vendor.example`, 'wss://*.live.example'],
};
"#;
        assert_eq!(
            Origins::read(source)?,
            origins(
                &["*.live.example", "api.vendor.example", "img.vendor.example"],
                &["CLERK_PUBLISHABLE_KEY", "IMAGE_URL"],
                &["${region}.vendor.example"],
            )
        );
        Ok(())
    }

    #[test]
    fn npm_aliases_resolve_to_their_target_package() -> Result<()> {
        let packages = dependencies(
            r#"{
                "dependencies": {
                    "analytics": "npm:posthog-js@^1.200.0",
                    "errors": "npm:@sentry/react@^8.0.0",
                    "direct": "^1.0.0"
                }
            }"#,
        )?;
        assert!(packages.contains(&"posthog-js".to_owned()), "{packages:?}");
        assert!(
            packages.contains(&"@sentry/react".to_owned()),
            "{packages:?}"
        );
        assert!(packages.contains(&"direct".to_owned()), "{packages:?}");
        Ok(())
    }
}
