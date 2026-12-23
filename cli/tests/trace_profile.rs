use std::{fs, path::Path};

use anyhow::{Context, Result, ensure};
use baukit_cli::{
    AuthProvider, Component, Components, NewOptions, QualityProfile, generate_new,
    security_txt::CivilDate,
};
use serde_yaml_ng::{Mapping, Value};

const TRACE_SERVICES: [&str; 4] = ["trace-volume", "trace-net", "trace-migrate", "trace-api"];
const TRACE_WORKERS: [&str; 2] = ["trace-worker-1", "trace-worker-2"];

fn options(
    parent: &Path,
    name: &str,
    components: &[Component],
    auth: Option<AuthProvider>,
) -> NewOptions {
    NewOptions {
        name: name.to_owned(),
        directory: parent.to_path_buf(),
        components: components.iter().copied().collect::<Components>(),
        auth,
        force: false,
        into_existing: false,
        resolve_lockfiles: false,
        baukit_path: None,
        port_offset: 0,
        quality: QualityProfile::Standard,
        issued_on: CivilDate::new(2026, 1, 15).ok(),
    }
}

fn compose_services(root: &Path) -> Result<Mapping> {
    let text = fs::read_to_string(root.join("compose.yaml"))?;
    let mut compose: Value = serde_yaml_ng::from_str(&text)?;
    compose.apply_merge()?;
    compose
        .get("services")
        .and_then(Value::as_mapping)
        .cloned()
        .context("compose.yaml has no services")
}

fn service<'a>(services: &'a Mapping, name: &str) -> Result<&'a Value> {
    services
        .get(name)
        .with_context(|| format!("compose.yaml lacks {name}"))
}

fn env_value<'a>(service: &'a Value, key: &str) -> Option<&'a str> {
    service.get("environment")?.get(key)?.as_str()
}

fn in_profile(service: &Value, profile: &str) -> bool {
    service
        .get("profiles")
        .and_then(Value::as_sequence)
        .is_some_and(|profiles| profiles.contains(&Value::from(profile)))
}

fn depends_on(service: &Value, name: &str) -> bool {
    service
        .get("depends_on")
        .and_then(|depends| depends.get(name))
        .is_some()
}

#[test]
fn every_backend_flavor_has_the_trace_profile() -> Result<()> {
    use Component::{Backend, Mcp, Platform, Web, Worker};
    let flavors: [(&str, &[Component], Option<AuthProvider>); 5] = [
        ("trace-backend", &[Backend], None),
        ("trace-worker", &[Backend, Worker], None),
        (
            "trace-auth",
            &[Backend, Worker, Web],
            Some(AuthProvider::Oidc),
        ),
        ("trace-platform", &[Backend, Worker, Platform], None),
        ("trace-mcp", &[Backend, Mcp], Some(AuthProvider::Clerk)),
    ];
    for (name, components, auth) in flavors {
        let parent = tempfile::tempdir()?;
        let root = generate_new(&options(parent.path(), name, components, auth))?;
        let services = compose_services(&root)?;
        for trace in TRACE_SERVICES {
            ensure!(
                in_profile(service(&services, trace)?, "trace"),
                "{name}: {trace} is not in the trace profile"
            );
        }
        ensure!(
            in_profile(service(&services, "trace-export")?, "trace-export")
                && !in_profile(service(&services, "trace-export")?, "trace"),
            "{name}: trace-export must run only when asked for"
        );
        for (service_name, definition) in &services {
            ensure!(
                definition.get("network_mode") != Some(&Value::from("host")),
                "{name}: {service_name:?} uses the host network"
            );
        }
        let worker = components.contains(&Worker);
        for trace in TRACE_WORKERS {
            ensure!(
                services.contains_key(trace) == worker,
                "{name}: {trace} present = {}, worker = {worker}",
                services.contains_key(trace)
            );
        }
        let api = service(&services, "trace-api")?;
        let prefix = name.to_uppercase().replace('-', "_");
        ensure!(
            env_value(api, "BAUKIT_TRACE_DIR") == Some("/traces"),
            "{name}: trace-api writes no traces"
        );
        let redis = env_value(api, &format!("{prefix}__RATE_LIMIT__REDIS_URL"));
        let net = service(&services, "trace-net")?;
        ensure!(
            redis.is_some() == auth.is_some() && depends_on(net, "keycloak") == auth.is_some(),
            "{name}: trace auth wiring does not follow --auth"
        );
        let forwarder = serde_yaml_ng::to_string(net.get("entrypoint").context("no entrypoint")?)?;
        ensure!(
            forwarder.contains("new Socket(\"keycloak\", 8080)") == auth.is_some(),
            "{name}: trace-net forwards Keycloak only with --auth"
        );
        let waits_for_forwarder = api
            .get("depends_on")
            .and_then(|services| services.get("trace-net"))
            .and_then(|condition| condition.get("condition"))
            == Some(&Value::from("service_healthy"));
        ensure!(
            waits_for_forwarder == auth.is_some()
                && net.get("healthcheck").is_some() == auth.is_some(),
            "{name}: trace-api must start after the Keycloak forwarder listens"
        );
        for (service_name, definition) in &services {
            let command = serde_yaml_ng::to_string(definition)?;
            ensure!(
                !command
                    .split(|character: char| !character.is_alphanumeric())
                    .any(|word| ["nc", "ncat", "netcat"].contains(&word)),
                "{name}: {service_name:?} runs netcat, which Falco reports when it executes a program"
            );
        }
    }
    Ok(())
}

#[test]
fn trace_services_write_to_the_host_directory_as_the_chosen_user() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let root = generate_new(&options(
        parent.path(),
        "trace-host",
        &[Component::Backend, Component::Worker],
        None,
    ))?;
    let services = compose_services(&root)?;
    let mount = Value::from("${BAUKIT_TRACE_HOST_DIR:-./.traces}:/traces");
    for trace in ["trace-api", "trace-worker-1", "trace-worker-2"] {
        let traced = service(&services, trace)?;
        let volumes = traced
            .get("volumes")
            .and_then(Value::as_sequence)
            .with_context(|| format!("{trace} has no volumes"))?;
        ensure!(volumes.contains(&mount), "{trace} misses the trace mount");
        ensure!(
            traced.get("network_mode") == Some(&Value::from("service:trace-net")),
            "{trace} does not share the trace-net namespace"
        );
        ensure!(
            traced.get("user") == Some(&Value::from("${BAUKIT_TRACE_USER:-65532:65532}")),
            "{trace} ignores BAUKIT_TRACE_USER"
        );
    }
    let mut ops_ports = Vec::new();
    for trace in ["trace-api", "trace-worker-1", "trace-worker-2"] {
        let traced = service(&services, trace)?;
        ensure!(
            env_value(traced, "HOSTNAME") == Some(trace),
            "{trace} shares trace-net's host name, so its trace file collides"
        );
        ops_ports.push(env_value(traced, "TRACE_HOST__OPS__PORT").map(str::to_owned));
        ensure!(
            env_value(traced, "TRACE_HOST__DATABASE__URL")
                .is_some_and(|url| url.starts_with("postgres://trace_host_app:app@postgres:5432/")),
            "{trace} does not reach the compose PostgreSQL"
        );
    }
    ops_ports.dedup();
    ensure!(
        ops_ports.len() == 3 && ops_ports.iter().all(Option::is_some),
        "the trace processes share an ops port on the host network: {ops_ports:?}"
    );
    let worker = service(&services, "trace-worker-2")?;
    ensure!(
        env_value(worker, "TRACE_HOST__WORKER__WORKER_ID")
            == Some("${BAUKIT_TRACE_WORKER_2_ID:-w2}"),
        "trace-worker-2 does not take its id from BAUKIT_TRACE_WORKER_2_ID"
    );
    let export = service(&services, "trace-export")?;
    let script = export
        .get("entrypoint")
        .and_then(Value::as_sequence)
        .and_then(|entrypoint| entrypoint.last())
        .and_then(Value::as_str)
        .context("trace-export has no script")?;
    ensure!(
        script.contains("-o /traces/database.ndjson")
            && script.contains("SELECT line FROM baukit_trace_events ORDER BY seq"),
        "trace-export does not write the database events next to the trace files"
    );
    ensure!(
        export
            .get("volumes")
            .and_then(Value::as_sequence)
            .is_some_and(|volumes| volumes.contains(&mount)),
        "trace-export misses the trace mount"
    );
    ensure!(
        fs::read_to_string(root.join(".gitignore"))?.contains("/.traces/"),
        ".traces is not ignored"
    );
    Ok(())
}

#[test]
fn the_stack_config_checks_traces_in_global_teardown() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let root = generate_new(&options(
        parent.path(),
        "trace-web",
        &[Component::Backend, Component::Web],
        Some(AuthProvider::Oidc),
    ))?;
    let config = fs::read_to_string(root.join("web/e2e/playwright.stack.config.ts"))?;
    ensure!(config.contains("globalTeardown: './stack/global-teardown.ts'"));
    ensure!(config.contains("testMatch: '*.spec.ts'"));
    ensure!(root.join("web/e2e/stack/trace-check.ts").is_file());
    let vitest = fs::read_to_string(root.join("web/vitest.config.ts"))?;
    ensure!(vitest.contains("'e2e/stack/*.test.ts'"));

    let client_only = tempfile::tempdir()?;
    let root = generate_new(&options(
        client_only.path(),
        "trace-client",
        &[Component::Web],
        Some(AuthProvider::Clerk),
    ))?;
    for path in [
        "web/e2e/stack",
        "web/e2e/faults",
        "web/e2e/playwright.faults.config.ts",
    ] {
        ensure!(!root.join(path).exists(), "{path} needs the stack specs");
    }
    let vitest = fs::read_to_string(root.join("web/vitest.config.ts"))?;
    ensure!(
        !vitest.contains("stack"),
        "a client without the stack specs includes them"
    );
    Ok(())
}
