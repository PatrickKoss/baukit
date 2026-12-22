use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::{
    doctor_dev_ports, doctor_layout,
    manifest::{AuthProvider, Manifest},
    ports,
    ports::{PortConfiguration, PortDeclaration},
};

#[derive(PartialEq)]
pub(crate) enum MakefileAssignment {
    Default,
    Immediate,
    Recursive,
}

pub(crate) fn makefile_assignment(line: &str) -> Option<(&str, MakefileAssignment, &str)> {
    if line.starts_with('\t') {
        return None;
    }
    let line = line.split('#').next()?.trim();
    let line = line.strip_prefix("export ").unwrap_or(line).trim_start();
    let (binding, value) = line.split_once('=')?;
    let binding = binding.trim_end();
    let (name, assignment) = if let Some(name) = binding.strip_suffix('?') {
        (name, MakefileAssignment::Default)
    } else if let Some(name) = binding.strip_suffix(':') {
        (name, MakefileAssignment::Immediate)
    } else {
        (binding, MakefileAssignment::Recursive)
    };
    let name = name.trim();
    if name.is_empty()
        || !name
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "_.-".contains(character))
    {
        return None;
    }
    Some((name, assignment, value.trim()))
}

pub(crate) fn expand_makefile_variables(
    source: &str,
    variables: &BTreeMap<String, String>,
    expanding: &mut BTreeSet<String>,
) -> String {
    let mut resolved = String::new();
    let mut remaining = source;
    while let Some((prefix, suffix)) = remaining.split_once('$') {
        resolved.push_str(prefix);
        if let Some(suffix) = suffix.strip_prefix('$') {
            resolved.push_str("$$");
            remaining = suffix;
            continue;
        }
        let delimiter = match suffix.chars().next() {
            Some('(') => ')',
            Some('{') => '}',
            _ => {
                resolved.push('$');
                remaining = suffix;
                continue;
            }
        };
        let Some((name, suffix)) = suffix[1..].split_once(delimiter) else {
            resolved.push('$');
            remaining = suffix;
            break;
        };
        let reference_length = remaining.len() - suffix.len();
        if let Some(value) = variables
            .get(name)
            .filter(|_| expanding.insert(name.to_owned()))
        {
            resolved.push_str(&expand_makefile_variables(value, variables, expanding));
            expanding.remove(name);
        } else {
            resolved.push_str(&remaining[prefix.len()..reference_length]);
        }
        remaining = suffix;
    }
    resolved.push_str(remaining);
    resolved
}

pub(crate) fn resolve_makefile_variables(source: &str) -> String {
    let mut variables = BTreeMap::new();
    for (name, assignment, value) in source.lines().filter_map(makefile_assignment) {
        if assignment == MakefileAssignment::Default && variables.contains_key(name) {
            continue;
        }
        let value = if assignment == MakefileAssignment::Immediate {
            expand_makefile_variables(value, &variables, &mut BTreeSet::new())
        } else {
            value.to_owned()
        };
        variables.insert(name.to_owned(), value);
    }
    expand_makefile_variables(source, &variables, &mut BTreeSet::new())
}

pub(crate) fn validate_port_configuration(
    root: &Path,
    manifest: &Manifest,
    successes: &mut Vec<String>,
    failures: &mut Vec<String>,
) -> Result<()> {
    let ports = match PortConfiguration::from_manifest(manifest) {
        Ok(ports) => ports,
        Err(error) => {
            failures.push(format!("invalid port configuration: {error}"));
            return Ok(());
        }
    };
    doctor_dev_ports::validate(root, manifest, &ports, successes, failures)?;
    if manifest.port_offset == 0
        && manifest
            .ports
            .keys()
            .all(|name| ports::is_dev_port(name) || name == "keycloak_extra")
    {
        successes.push("no port offset is configured".to_owned());
        return Ok(());
    }
    let initial_failure_count = failures.len();
    for (relative, snippet) in expected_port_snippets(root, manifest, &ports, failures)? {
        let relative = relative.replace("PLACEHOLDER", &manifest.app.name);
        let path = root.join(&relative);
        if !path.is_file() {
            continue;
        }
        let source = crate::doctor_layout::read_text(&path)?;
        if snippet_mismatches(&relative, &snippet, source, &ports)? {
            failures.push(if manifest.ports.is_empty() {
                format!(
                    "generated file `{relative}` does not use port offset {}",
                    manifest.port_offset
                )
            } else {
                format!(
                    "generated file `{relative}` does not match declared ports (expected `{snippet}`)"
                )
            });
        }
    }
    if failures.len() == initial_failure_count {
        successes.push(if manifest.ports.is_empty() {
            format!("generated files use port offset {}", manifest.port_offset)
        } else {
            "generated files use declared host and container ports".to_owned()
        });
    }
    Ok(())
}

type Snippet = (&'static str, String);

/// The `(file, snippet)` pairs whose ports must match the configuration.
fn expected_port_snippets(
    root: &Path,
    manifest: &Manifest,
    ports: &PortConfiguration,
    failures: &mut Vec<String>,
) -> Result<Vec<(String, String)>> {
    let components = manifest.capabilities.components;
    let mut expected = Vec::new();
    if components.backend() {
        expected.extend(backend_snippets(root, manifest, ports, failures)?);
    }
    let oidc_keycloak = oidc_clients_use_bundled_keycloak(root, manifest)?;
    if components.mobile() {
        expected.extend(mobile_snippets(
            ports,
            manifest.capabilities.auth.is_some(),
            oidc_keycloak,
        ));
    }
    if components.web() {
        expected.extend(web_snippets(ports, oidc_keycloak));
    }
    if provider_clients_use_bundled_keycloak(root, manifest)? {
        expected.extend(provider_snippets(manifest, ports));
    }
    let mut expected = expected
        .into_iter()
        .map(|(path, snippet)| (path.to_owned(), snippet))
        .collect::<Vec<_>>();
    if components.backend() && oidc_keycloak {
        expected.extend(rust_identity_snippets(root, manifest, ports)?);
    }
    Ok(expected)
}

fn backend_snippets(
    root: &Path,
    manifest: &Manifest,
    ports: &PortConfiguration,
    failures: &mut Vec<String>,
) -> Result<Vec<Snippet>> {
    let redis_port = validate_compose_ports(root, manifest, ports, failures)?;
    let container_port = |name: &str, host: u16| {
        manifest
            .ports
            .get(name)
            .and_then(PortDeclaration::as_mapping)
            .and_then(|port| port.container)
            .unwrap_or(host)
    };
    let mut expected = vec![
        ("Makefile", format!("HTTP__PORT={}", ports.api)),
        ("Makefile", format!("OPS__PORT={}", ports.ops)),
        (
            "deploy/values.yaml",
            format!("http: {}", container_port("api", ports.api)),
        ),
        (
            "deploy/values.yaml",
            format!("ops: {}", container_port("ops", ports.ops)),
        ),
    ];
    if doctor_layout::uses_redis(root, manifest)? {
        expected.push((
            "Makefile",
            format!("REDIS_URL=redis://127.0.0.1:{redis_port}/"),
        ));
    }
    if uses_bundled_keycloak(root, manifest)? {
        expected.extend([
            ("Makefile", format!("localhost:{}/realms/", ports.keycloak)),
            ("scripts/pkce-login.py", format!("localhost:{}", ports.api)),
        ]);
    }
    Ok(expected)
}

fn mobile_snippets(ports: &PortConfiguration, auth: bool, oidc_keycloak: bool) -> Vec<Snippet> {
    let mut expected = vec![
        ("mobile/.env.example", format!("localhost:{}", ports.api)),
        ("mobile/src/api.ts", format!("localhost:{}", ports.api)),
    ];
    if auth {
        expected.push((
            "mobile/src/api-base-url.ts",
            format!("localhost:{}", ports.api),
        ));
    }
    if oidc_keycloak {
        let realm = format!("localhost:{}/realms/", ports.keycloak);
        expected.extend([
            ("mobile/.env.example", realm.clone()),
            ("mobile/app.config.ts", realm.clone()),
            ("mobile/src/auth.ts", realm),
            (
                "mobile/src/delete-profile.ts",
                format!("localhost:{}", ports.api),
            ),
        ]);
    }
    expected
}

fn web_snippets(ports: &PortConfiguration, oidc_keycloak: bool) -> Vec<Snippet> {
    let mut expected = vec![
        ("web/.env.example", format!("localhost:{}", ports.api)),
        ("web/csp/origins.ts", format!("localhost:{}", ports.api)),
        (
            "web/src/test-runtime-config.ts",
            format!("localhost:{}", ports.api),
        ),
    ];
    if oidc_keycloak {
        let realm = format!("localhost:{}/realms/", ports.keycloak);
        expected.extend([
            ("web/.env.example", realm.clone()),
            ("web/csp/origins.ts", realm.clone()),
            ("web/src/test-runtime-config.ts", realm),
            (
                "web/e2e/stack/keycloak.ts",
                format!("localhost:{}", ports.keycloak),
            ),
        ]);
    }
    expected
}

fn provider_snippets(manifest: &Manifest, ports: &PortConfiguration) -> Vec<Snippet> {
    let components = manifest.capabilities.components;
    let realm = format!("localhost:{}/realms/", ports.keycloak);
    let mut expected = Vec::new();
    if components.web() {
        expected.extend([
            ("web/.env.example", realm.clone()),
            ("web/csp/origins.ts", realm.clone()),
            ("web/src/test-runtime-config.ts", realm.clone()),
        ]);
    }
    if components.mobile() {
        expected.push(("mobile/.env.example", realm));
        let qa_port = format!("{QA_KEYCLOAK_PORT_VARIABLE}{QA_KEYCLOAK_PORT}");
        for script in QA_KEYCLOAK_SCRIPTS {
            expected.push((script, qa_port.clone()));
        }
    }
    expected
}

fn rust_identity_snippets(
    root: &Path,
    manifest: &Manifest,
    ports: &PortConfiguration,
) -> Result<Vec<(String, String)>> {
    let mut expected = Vec::new();
    for krate in doctor_layout::rust_crates(root, manifest)? {
        for path in krate.sources {
            let source = crate::doctor_layout::read_text(&path)?;
            let relative = path.strip_prefix(root)?.to_string_lossy().into_owned();
            if source.contains("identity_admin_realm:") {
                expected.push((
                    relative.clone(),
                    format!("localhost:{}/realms/", ports.keycloak),
                ));
            }
            if source.contains("identity_admin_base_url:") {
                expected.push((relative, format!("localhost:{}", ports.keycloak)));
            }
        }
    }
    Ok(expected)
}

fn snippet_mismatches(
    relative: &str,
    snippet: &str,
    source: String,
    ports: &PortConfiguration,
) -> Result<bool> {
    let source = if relative == "Makefile" {
        resolve_makefile_variables(&source)
    } else {
        source
    };
    if snippet.starts_with(QA_KEYCLOAK_PORT_VARIABLE) {
        return Ok(has_mismatched_qa_keycloak_port(&source, ports));
    }
    if relative == "Makefile" && snippet.starts_with("REDIS_URL=") {
        return redis_url_mismatches(snippet, &source);
    }
    if relative.ends_with(".rs")
        || is_environment_capable_source(relative)
        || (relative == "Makefile" && snippet.contains("/realms/"))
    {
        return loopback_snippet_mismatches(relative, snippet, &source, ports);
    }
    Ok(!source.contains(snippet))
}

fn redis_url_mismatches(snippet: &str, source: &str) -> Result<bool> {
    let expected_port = loopback_ports(snippet, false)
        .first()
        .copied()
        .context("expected Redis port")?;
    let redis_sources = source
        .split("redis://")
        .skip(1)
        .map(|tail| {
            tail.split(|character: char| {
                character.is_whitespace() || matches!(character, '}' | '\'' | '"')
            })
            .next()
            .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join("\n");
    let actual_ports = loopback_ports(&redis_sources, false);
    Ok(actual_ports.is_empty() || actual_ports.iter().any(|port| *port != expected_port))
}

fn loopback_snippet_mismatches(
    relative: &str,
    snippet: &str,
    source: &str,
    ports: &PortConfiguration,
) -> Result<bool> {
    let expected_port =
        localhost_port(snippet).context("expected snippet has no localhost port")?;
    let issuer = snippet.contains("/realms/");
    let source = source.replace("${KEYCLOAK_PORT}", &ports.keycloak.to_string());
    let source = if relative.ends_with(".rs") && !issuer {
        source
            .split("identity_admin_base_url:")
            .skip(1)
            .filter_map(|field| field.split(',').next())
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        source
    };
    if matches!(relative, "mobile/src/api.ts" | "mobile/src/api-base-url.ts") {
        return Ok(loopback_ports(&source, issuer).iter().any(|port| {
            *port != expected_port && !(issuer && ports.keycloak_extra.contains(port))
        }));
    }
    Ok(has_mismatched_loopback_port(
        &source,
        expected_port,
        &ports.keycloak_extra,
        issuer,
    ))
}

pub(crate) fn is_environment_capable_source(relative: &str) -> bool {
    matches!(
        relative,
        "mobile/.env.example"
            | "web/.env.example"
            | "mobile/src/api.ts"
            | "mobile/src/api-base-url.ts"
            | "mobile/src/auth.ts"
            | "mobile/src/delete-profile.ts"
            | "mobile/app.config.ts"
            | "web/csp/origins.ts"
            | "web/src/test-runtime-config.ts"
            | "web/e2e/stack/keycloak.ts"
            | "scripts/pkce-login.py"
    ) || relative.ends_with("-bin/src/lib.rs")
}

#[derive(Deserialize)]
pub(crate) struct ComposeFile {
    #[serde(default)]
    services: BTreeMap<String, ComposeService>,
}

#[derive(Deserialize)]
pub(crate) struct ComposeService {
    #[serde(default)]
    network_mode: Option<String>,
    #[serde(default)]
    ports: Vec<ComposePort>,
    #[serde(default)]
    environment: serde_yaml_ng::Value,
}

impl ComposeService {
    /// The value of the first variable whose name ends in `suffix`.
    fn setting(&self, suffix: &str) -> Option<String> {
        match &self.environment {
            serde_yaml_ng::Value::Mapping(variables) => variables
                .iter()
                .find(|(name, _)| name.as_str().is_some_and(|name| name.ends_with(suffix)))
                .and_then(|(_, value)| {
                    value
                        .as_str()
                        .map(str::to_owned)
                        .or_else(|| value.as_u64().map(|port| port.to_string()))
                }),
            serde_yaml_ng::Value::Sequence(variables) => variables
                .iter()
                .filter_map(|variable| variable.as_str()?.split_once('='))
                .find(|(name, _)| name.ends_with(suffix))
                .map(|(_, value)| value.to_owned()),
            _ => None,
        }
    }

    fn mappings(&self) -> impl Iterator<Item = (u16, u16)> {
        self.ports.iter().filter_map(|port| {
            port.literal_mapping()
                .or_else(|| port.parameterized_default_mapping())
        })
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(crate) enum ComposePort {
    Short(String),
    ContainerOnly(u16),
    Long {
        target: PublishedPort,
        published: Option<PublishedPort>,
    },
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(crate) enum PublishedPort {
    Number(u16),
    Text(String),
}

impl PublishedPort {
    fn literal(&self) -> Option<u16> {
        match self {
            Self::Number(port) => Some(*port),
            Self::Text(port) => port.parse().ok(),
        }
    }
}

pub(crate) fn compose_parameter_default(port: &str) -> Option<u16> {
    let parameter = port.rsplit_once("${")?.1.strip_suffix('}')?;
    let (_, value) = parameter
        .split_once(":-")
        .or_else(|| parameter.split_once('-'))?;
    value.parse().ok()
}

impl ComposePort {
    fn literal_mapping(&self) -> Option<(u16, u16)> {
        match self {
            Self::Short(mapping) => {
                let (published, target) = mapping.rsplit_once(':')?;
                let target = target.split('/').next()?.parse().ok()?;
                let published = published.rsplit(':').next()?.parse().ok()?;
                Some((target, published))
            }
            Self::Long { target, published } => {
                Some((target.literal()?, published.as_ref()?.literal()?))
            }
            Self::ContainerOnly(_port) => None,
        }
    }

    fn parameterized_default_mapping(&self) -> Option<(u16, u16)> {
        match self {
            Self::Short(mapping) => {
                let (published, target) = mapping.rsplit_once(':')?;
                let target = target.split('/').next()?.parse().ok()?;
                Some((target, compose_parameter_default(published)?))
            }
            Self::Long {
                target,
                published: Some(PublishedPort::Text(published)),
            } => Some((target.literal()?, compose_parameter_default(published)?)),
            Self::Long { .. } | Self::ContainerOnly(_) => None,
        }
    }
}

const POSTGRES_CONTAINER_PORT: u16 = 5432;
const KEYCLOAK_CONTAINER_PORT: u16 = 8080;
const REDIS_CONTAINER_PORT: u16 = 6379;
/// The ports of baukit-config when a product sets none.
const DEFAULT_API_PORT: u16 = 8080;
const DEFAULT_OPS_PORT: u16 = 9090;
/// The services of the generated compose.yaml that run the API.
const API_SERVICES: [&str; 3] = ["api", "backend", "trace-api"];

/// Resolves `<<` keys, so a setting from a shared anchor counts for each service that merges it.
fn parse_compose(source: &str) -> Result<ComposeFile> {
    let mut document: serde_yaml_ng::Value = serde_yaml_ng::from_str(source)?;
    document.apply_merge()?;
    Ok(serde_yaml_ng::from_value(document)?)
}

/// Checks compose.yaml port mappings and returns the host port Redis publishes.
pub(crate) fn validate_compose_ports(
    root: &Path,
    manifest: &Manifest,
    ports: &PortConfiguration,
    failures: &mut Vec<String>,
) -> Result<u16> {
    let path = root.join("compose.yaml");
    if !path.is_file() {
        return Ok(ports.redis);
    }
    let compose = parse_compose(&crate::doctor_layout::read_text(&path)?)
        .context("could not parse compose.yaml")?;
    let mut mappings = vec![("postgres", POSTGRES_CONTAINER_PORT, ports.postgres)];
    if uses_bundled_keycloak(root, manifest)? {
        mappings.push(("keycloak", KEYCLOAK_CONTAINER_PORT, ports.keycloak));
    }
    if doctor_layout::uses_redis(root, manifest)? {
        mappings.push(("redis", REDIS_CONTAINER_PORT, ports.redis));
    }
    validate_declared_compose_ports(&compose, manifest, failures);
    validate_compose_listeners(root, &compose, ports, failures)?;
    validate_offset_compose_ports(&compose, manifest, &mappings, failures);
    Ok(compose_redis_port(&compose, manifest).unwrap_or(ports.redis))
}

fn default_compose_service<'a>(compose: &ComposeFile, port_name: &'a str) -> &'a str {
    match port_name {
        "api" | "ops" if compose.services.contains_key("backend") => "backend",
        "api" | "ops" => "api",
        "fake_provider" => "fake-provider",
        name => name,
    }
}

/// The service that publishes the ports of `name`: another one when `name` joins its network namespace.
fn publishing_service<'a>(compose: &'a ComposeFile, name: &'a str) -> &'a str {
    compose
        .services
        .get(name)
        .and_then(|service| service.network_mode.as_deref()?.strip_prefix("service:"))
        .unwrap_or(name)
}

fn validate_declared_compose_ports(
    compose: &ComposeFile,
    manifest: &Manifest,
    failures: &mut Vec<String>,
) {
    for (name, declaration) in &manifest.ports {
        let Some(mapping) = declaration.as_mapping() else {
            continue;
        };
        let Some(container) = mapping.container else {
            continue;
        };
        let service_name = mapping
            .service
            .as_deref()
            .unwrap_or_else(|| default_compose_service(compose, name));
        let service_name = publishing_service(compose, service_name);
        let Some(service) = compose.services.get(service_name) else {
            continue;
        };
        let actual = service.mappings().collect::<Vec<_>>();
        let expected = (container, mapping.host);
        if !actual.contains(&expected)
            || actual
                .iter()
                .any(|port| (port.0 == container || port.1 == mapping.host) && *port != expected)
        {
            failures.push(format!(
                "compose.yaml service `{service_name}` must publish declared ports.{name} host {} to container {container}",
                mapping.host
            ));
        }
    }
}

/// Checks that the API listens on the container ports that compose.yaml publishes for it. Without a
/// setting there it listens on the port in `config/local.toml`, or else on the default of baukit-config.
fn validate_compose_listeners(
    root: &Path,
    compose: &ComposeFile,
    ports: &PortConfiguration,
    failures: &mut Vec<String>,
) -> Result<()> {
    let config = root.join("config/local.toml");
    let config: toml::Table = if config.is_file() {
        toml::from_str(&doctor_layout::read_text(&config)?)
            .context("could not parse config/local.toml")?
    } else {
        toml::Table::new()
    };
    let configured = |section: &str, default: u16| {
        config
            .get(section)
            .and_then(|settings| settings.get("port")?.as_integer())
            .and_then(|port| u16::try_from(port).ok())
            .unwrap_or(default)
    };
    let listeners = [
        (
            "__HTTP__PORT",
            ports.api,
            configured("http", DEFAULT_API_PORT),
        ),
        (
            "__OPS__PORT",
            ports.ops,
            configured("ops", DEFAULT_OPS_PORT),
        ),
    ];
    for name in API_SERVICES {
        let Some(service) = compose.services.get(name) else {
            continue;
        };
        let publisher = publishing_service(compose, name);
        let Some(published) = compose.services.get(publisher) else {
            continue;
        };
        for (suffix, host, fallback) in listeners {
            let Some((container, _)) = published.mappings().find(|mapping| mapping.1 == host)
            else {
                continue;
            };
            let listening = match service.setting(suffix) {
                None => Some(fallback),
                Some(value) => value
                    .parse()
                    .ok()
                    .or_else(|| compose_parameter_default(&value)),
            };
            if listening.is_some_and(|port| port != container) {
                failures.push(format!(
                    "compose.yaml service `{name}` must set *{suffix} to {container}, the container port that `{publisher}` publishes on {host}"
                ));
            }
        }
    }
    Ok(())
}

fn validate_offset_compose_ports(
    compose: &ComposeFile,
    manifest: &Manifest,
    mappings: &[(&str, u16, u16)],
    failures: &mut Vec<String>,
) {
    for &(service_name, target, expected) in mappings {
        if manifest.ports.contains_key(service_name) {
            continue;
        }
        let Some(service) = compose.services.get(service_name) else {
            continue;
        };
        if service
            .ports
            .iter()
            .filter_map(ComposePort::literal_mapping)
            .any(|(container, published)| {
                (container == target && published != expected)
                    || (published == expected && container != target)
            })
        {
            failures.push(format!(
                "generated file `compose.yaml` does not use port offset {} for container port {target}",
                manifest.port_offset
            ));
        }
    }
}

fn compose_redis_port(compose: &ComposeFile, manifest: &Manifest) -> Option<u16> {
    let service_name = manifest
        .ports
        .get("redis")
        .and_then(PortDeclaration::as_mapping)
        .and_then(|mapping| mapping.service.as_deref())
        .unwrap_or("redis");
    compose
        .services
        .get(service_name)?
        .ports
        .iter()
        .filter_map(ComposePort::parameterized_default_mapping)
        .find_map(|(target, published)| (target == REDIS_CONTAINER_PORT).then_some(published))
}

pub(crate) fn localhost_port(snippet: &str) -> Option<u16> {
    snippet
        .split_once("localhost:")?
        .1
        .split(|character: char| !character.is_ascii_digit())
        .next()?
        .parse()
        .ok()
}

pub(crate) fn loopback_ports(source: &str, issuer: bool) -> Vec<u16> {
    ["localhost:", "127.0.0.1:", "[::1]:"]
        .into_iter()
        .flat_map(|marker| source.match_indices(marker))
        .filter_map(|(index, marker)| {
            let suffix = &source[index + marker.len()..];
            let length = suffix.bytes().take_while(u8::is_ascii_digit).count();
            if suffix[length..].starts_with("/realms/") != issuer {
                return None;
            }
            suffix[..length].parse::<u16>().ok()
        })
        .collect()
}

pub(crate) fn has_mismatched_loopback_port(
    source: &str,
    expected_port: u16,
    extra_issuer_ports: &[u16],
    issuer: bool,
) -> bool {
    let ports = loopback_ports(source, issuer);
    if issuer {
        ports
            .iter()
            .any(|port| *port != expected_port && !extra_issuer_ports.contains(port))
    } else {
        !ports.is_empty() && !ports.contains(&expected_port)
    }
}

pub(crate) const QA_KEYCLOAK_PORT_VARIABLE: &str = "BAUKIT_QA_KEYCLOAK_PORT:-";
pub(crate) const QA_KEYCLOAK_PORT: u16 = 18081;
pub(crate) const QA_KEYCLOAK_SCRIPTS: [&str; 5] = [
    "mobile/scripts/qa/docker-compose.qa.yml",
    "mobile/scripts/qa/services.sh",
    "mobile/scripts/qa/build-android.sh",
    "mobile/scripts/qa/build-ios.sh",
    "mobile/scripts/qa/android-env.sh",
];

pub(crate) const KEYCLOAK_PORT_VARIABLE_SUFFIX: &str = "_KEYCLOAK_PORT";

/// The defaults of `${NAME_KEYCLOAK_PORT:-<port>}` expansions. A default that
/// nests another expansion is skipped, since the inner one carries the port.
pub(crate) fn qa_keycloak_port_defaults(source: &str) -> Vec<Option<u16>> {
    source
        .match_indices("${")
        .filter_map(|(start, _)| {
            let (name, default) = source[start + 2..].split_once(":-")?;
            let keycloak_port_variable = name.ends_with(KEYCLOAK_PORT_VARIABLE_SUFFIX)
                && name.chars().all(|character| {
                    character.is_ascii_uppercase() || character.is_ascii_digit() || character == '_'
                });
            if !keycloak_port_variable || default.starts_with("${") {
                return None;
            }
            let digits = default
                .chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>();
            Some(digits.parse::<u16>().ok())
        })
        .collect()
}

pub(crate) fn has_mismatched_qa_keycloak_port(source: &str, declared: &PortConfiguration) -> bool {
    let accepted = |port: u16| {
        port == QA_KEYCLOAK_PORT
            || port == declared.keycloak
            || declared
                .qa_ports()
                .is_ok_and(|qa_ports| qa_ports.keycloak == port)
            || declared.keycloak_extra.contains(&port)
    };
    let ports = qa_keycloak_port_defaults(source);
    ports.is_empty() || ports.iter().any(|port| !port.is_some_and(accepted))
}

pub(crate) fn provider_clients_use_bundled_keycloak(
    root: &Path,
    manifest: &Manifest,
) -> Result<bool> {
    Ok(matches!(
        manifest.capabilities.auth,
        Some(AuthProvider::Clerk | AuthProvider::Workos)
    ) && uses_bundled_keycloak(root, manifest)?)
}

pub(crate) fn oidc_clients_use_bundled_keycloak(root: &Path, manifest: &Manifest) -> Result<bool> {
    Ok(manifest.capabilities.auth == Some(AuthProvider::Oidc)
        && uses_bundled_keycloak(root, manifest)?)
}

pub(crate) fn uses_bundled_keycloak(root: &Path, manifest: &Manifest) -> Result<bool> {
    if manifest.capabilities.auth.is_none() {
        return Ok(false);
    }
    let path = root.join("config/local.toml");
    if !path.is_file() {
        return Ok(true);
    }
    let config: toml::Value = toml::from_str(&crate::doctor_layout::read_text(path)?)
        .context("could not parse config/local.toml")?;
    let issuer = config
        .get("auth")
        .and_then(|auth| auth.get("issuer"))
        .and_then(toml::Value::as_str);
    let ports = PortConfiguration::from_manifest(manifest)?;
    Ok(issuer.is_none_or(|issuer| {
        ["localhost", "127.0.0.1"].into_iter().any(|host| {
            issuer.trim_end_matches('/')
                == format!(
                    "http://{host}:{}/realms/{}",
                    ports.keycloak, manifest.app.name
                )
        })
    }))
}
