use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use baukit_cli::{
    AuthProvider, Component, Components, NewOptions, PortDeclaration, QualityProfile, doctor,
    generate_new, read_manifest,
};

fn options(directory: &Path) -> NewOptions {
    NewOptions {
        name: "dev-ports-product".to_owned(),
        directory: directory.to_owned(),
        components: Components::from([
            Component::Backend,
            Component::Mobile,
            Component::Web,
            Component::Mcp,
        ]),
        auth: Some(AuthProvider::Oidc),
        force: true,
        into_existing: true,
        resolve_lockfiles: false,
        baukit_path: Some(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../rust")),
        port_offset: 0,
        quality: QualityProfile::Standard,
        issued_on: None,
    }
}

const RENDERED_FILES: &[&str] = &[
    "web/vite.config.ts",
    "web/e2e/playwright.config.ts",
    "web/e2e/playwright.stack.config.ts",
    "web/README.md",
    "mobile/package.json",
    "mobile/README.md",
    "keycloak/realm.json",
    "keycloak/reconcile.json",
    "backend/crates/dev-ports-product-bin/src/lib.rs",
    "backend/crates/dev-ports-product-bin/src/browser_session.rs",
    "backend/crates/dev-ports-product-bin/src/credentials.rs",
    "backend/tests/snapshots/integration__config_loader__effective_settings.snap",
    "config/local.toml",
    "scripts/pkce-login.py",
];

fn declared_product(root: &Path, declarations: &str) -> anyhow::Result<()> {
    let options = options(root);
    generate_new(&options)?;
    let manifest = root.join("baukit.toml");
    let source = fs::read_to_string(&manifest)? + "\n[ports]\n" + declarations;
    fs::write(&manifest, &source)?;
    for relative in RENDERED_FILES {
        fs::remove_file(root.join(relative))?;
    }
    generate_new(&options)?;
    assert_eq!(fs::read_to_string(&manifest)?, source);
    Ok(())
}

fn configure_authorized_origins(root: &Path) -> anyhow::Result<()> {
    let path = root.join("backend/crates/dev-ports-product-bin/src/lib.rs");
    let source = fs::read_to_string(&path)?;
    assert!(source.contains("authorized_parties: Vec::new()"));
    fs::write(
        path,
        source.replace(
            "authorized_parties: Vec::new()",
            "authorized_parties: vec![\"http://localhost:5673\".into()]",
        ),
    )?;
    Ok(())
}

#[test]
fn declared_dev_ports_render_all_consumers_and_pass_doctor() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = parent.path();
    declared_product(
        root,
        "web = { host = 5673 }\nweb_preview = { host = 4773 }\nmetro = { host = 8093 }\n",
    )?;
    for (relative, snippet) in [
        ("web/vite.config.ts", "server: {\n    port: 5673"),
        ("web/vite.config.ts", "preview: {\n    port: 4773"),
        ("web/e2e/playwright.config.ts", "?? '4773'"),
        ("web/e2e/playwright.stack.config.ts", "?? '5673'"),
        ("keycloak/realm.json", "http://localhost:5673/*"),
        ("keycloak/realm.json", "http://localhost:5673\""),
        ("keycloak/reconcile.json", "http://localhost:5673/*"),
        ("keycloak/reconcile.json", "http://localhost:5673\""),
        (
            "backend/crates/dev-ports-product-bin/src/lib.rs",
            "authorized_parties: Vec::new()",
        ),
        (
            "scripts/pkce-login.py",
            "default=\"http://localhost:5673/\"",
        ),
        ("web/README.md", "defaults to 5673"),
    ] {
        assert!(
            fs::read_to_string(root.join(relative))?.contains(snippet),
            "{relative}: {snippet}"
        );
    }
    let package: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(root.join("mobile/package.json"))?)?;
    for script in ["start", "android", "ios"] {
        assert!(
            package["scripts"][script]
                .as_str()
                .expect("script")
                .ends_with("--port 8093")
        );
    }
    let results = doctor(root)?;
    for name in ["web", "web_preview", "metro"] {
        assert!(
            results
                .iter()
                .any(|result| result.contains(&format!("declared ports.{name} host")))
        );
    }
    Ok(())
}

#[test]
fn doctor_checks_the_api_port_on_the_service_that_owns_its_network() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = generate_new(&options(parent.path()))?;
    let manifest = root.join("baukit.toml");
    let source = fs::read_to_string(&manifest)?;
    for (host, container, accepted) in [(8080, 8080, true), (8080, 8088, false)] {
        fs::write(
            &manifest,
            format!("{source}\n[ports]\napi = {{ host = {host}, container = {container} }}\n"),
        )?;
        let refused = doctor(&root).err().map(|error| format!("{error:#}"));
        let reported = refused.is_some_and(|error| {
            error.contains("service `trace-net` must publish declared ports.api")
        });
        assert_eq!(reported, !accepted, "{host}:{container}");
    }
    Ok(())
}

#[test]
fn compose_services_listen_on_the_declared_container_ports() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let options = options(parent.path());
    let root = generate_new(&options)?;
    let manifest = root.join("baukit.toml");
    let source = fs::read_to_string(&manifest)?
        + "\n[ports]\napi = { host = 8080, container = 8000 }\nops = { host = 9090, container = 9000 }\n";
    fs::write(&manifest, source)?;
    for relative in ["Makefile", "compose.yaml", "deploy/values.yaml"] {
        fs::remove_file(root.join(relative))?;
    }
    generate_new(&options)?;

    let compose = fs::read_to_string(root.join("compose.yaml"))?;
    assert_eq!(compose.matches("__HTTP__PORT: \"8000\"").count(), 2);
    assert_eq!(compose.matches("__OPS__PORT: \"9000\"").count(), 2);
    assert!(compose.contains("- \"8080:8000\""));
    assert!(compose.contains("- \"127.0.0.1:9090:9000\""));
    doctor(&root)?;
    for (setting, value) in [("__HTTP__PORT", 8000), ("__OPS__PORT", 9000)] {
        for (index, service) in ["backend", "trace-api"].into_iter().enumerate() {
            for wrong in ["", "      DEV_PORTS_PRODUCT__SETTING: \"8123\"\n"] {
                let line = format!("      DEV_PORTS_PRODUCT{setting}: \"{value}\"\n");
                let (start, _) = compose.match_indices(&line).nth(index).expect("setting");
                let mut edited = compose.clone();
                edited.replace_range(
                    start..start + line.len(),
                    &wrong.replace("__SETTING", setting),
                );
                fs::write(root.join("compose.yaml"), edited)?;
                let error = format!("{:#}", doctor(&root).expect_err("a wrong listening port"));
                let expected = format!("service `{service}` must set *{setting} to {value}");
                assert!(error.contains(&expected), "{expected}: {error}");
            }
        }
    }
    let unset = compose
        .lines()
        .filter(|line| !line.contains("__HTTP__PORT: ") && !line.contains("__OPS__PORT: \"9000\""))
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(root.join("compose.yaml"), unset)?;
    let config = root.join("config/local.toml");
    let mut local: toml::Table = toml::from_str(&fs::read_to_string(&config)?)?;
    for (section, port) in [("http", 8000), ("ops", 9000)] {
        local
            .entry(section)
            .or_insert_with(|| toml::Table::new().into())
            .as_table_mut()
            .expect("a table")
            .insert("port".to_owned(), port.into());
    }
    fs::write(config, toml::to_string(&local)?)?;
    doctor(&root)?;
    Ok(())
}

#[test]
fn doctor_rejects_drift_in_every_web_port_consumer() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = parent.path();
    declared_product(
        root,
        "web = { host = 5673 }\nweb_preview = { host = 4773 }\n",
    )?;
    configure_authorized_origins(root)?;
    for (relative, correct, wrong, declaration) in [
        ("web/vite.config.ts", "port: 5673", "port: 5674", "web"),
        (
            "web/e2e/playwright.stack.config.ts",
            "'5673'",
            "'5674'",
            "web",
        ),
        (
            "web/e2e/playwright.config.ts",
            "'4773'",
            "'4774'",
            "web_preview",
        ),
        (
            "keycloak/realm.json",
            "localhost:5673/*",
            "localhost:5674/*",
            "web",
        ),
        (
            "keycloak/realm.json",
            "localhost:5673\"",
            "localhost:5674\"",
            "web",
        ),
        (
            "keycloak/reconcile.json",
            "localhost:5673/*",
            "localhost:5674/*",
            "web",
        ),
        (
            "keycloak/reconcile.json",
            "localhost:5673\"",
            "localhost:5674\"",
            "web",
        ),
        (
            "backend/crates/dev-ports-product-bin/src/lib.rs",
            "localhost:5673",
            "localhost:5674",
            "web",
        ),
        (
            "scripts/pkce-login.py",
            "localhost:5673",
            "localhost:5674",
            "web",
        ),
    ] {
        let path = root.join(relative);
        let source = fs::read_to_string(&path)?;
        assert!(source.contains(correct));
        fs::write(&path, source.replace(correct, wrong))?;
        let error = doctor(root)
            .expect_err("doctor must reject stale port")
            .to_string();
        assert!(
            error.contains(relative) && error.contains(&format!("ports.{declaration}")),
            "{error}"
        );
        if relative.ends_with("-bin/src/lib.rs") {
            assert_eq!(
                error.matches("does not match declared ports.web").count(),
                1,
                "{error}"
            );
        }
        assert!(
            error.contains(if declaration == "web" {
                "found port 5674"
            } else {
                "found port 4774"
            }),
            "{error}"
        );
        fs::write(path, source)?;
    }
    Ok(())
}

const BROWSER_PORTS: &str = "web = { host = 5673 }\nweb_preview = { host = 4773 }\nmetro = { host = 8093 }\nweb_extra = [8082, 19006]\n";

#[test]
fn doctor_accepts_all_declared_browser_ports_in_keycloak() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = parent.path();
    declared_product(root, BROWSER_PORTS)?;
    for (relative, fields) in [
        ("keycloak/realm.json", ["webOrigins", "redirectUris"]),
        (
            "keycloak/reconcile.json",
            ["activeOrigins", "activeRedirectUris"],
        ),
    ] {
        let path = root.join(relative);
        let mut json: serde_json::Value = serde_json::from_str(&fs::read_to_string(&path)?)?;
        let client = json["clients"]
            .as_array_mut()
            .expect("clients")
            .iter_mut()
            .find(|client| client["clientId"] == "dev-ports-product-web")
            .expect("web client");
        for (field, suffix) in fields.into_iter().zip(["", "/*"]) {
            client[field] = [5673, 4773, 8093, 8082, 19006]
                .into_iter()
                .zip(["localhost", "127.0.0.1", "[::1]"].into_iter().cycle())
                .map(|(port, host)| format!("http://{host}:{port}{suffix}"))
                .collect::<Vec<_>>()
                .into();
        }
        fs::write(path, serde_json::to_string_pretty(&json)?)?;
    }
    doctor(root)?;
    Ok(())
}

#[test]
fn doctor_lists_accepted_browser_ports_for_undeclared_origins() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = parent.path();
    declared_product(root, BROWSER_PORTS)?;
    configure_authorized_origins(root)?;
    for (relative, correct) in [
        ("keycloak/realm.json", "localhost:5673\""),
        ("keycloak/realm.json", "localhost:5673/*"),
        ("keycloak/reconcile.json", "localhost:5673\""),
        ("keycloak/reconcile.json", "localhost:5673/*"),
        (
            "backend/crates/dev-ports-product-bin/src/lib.rs",
            "localhost:5673",
        ),
    ] {
        let path = root.join(relative);
        let source = fs::read_to_string(&path)?;
        assert!(source.contains(correct), "{relative}: {correct}");
        fs::write(
            &path,
            source.replace(correct, &correct.replace("5673", "5674")),
        )?;
        let error = doctor(root)
            .expect_err("undeclared browser port must fail")
            .to_string();
        assert!(error.contains(relative), "{error}");
        assert!(error.contains("found port 5674"), "{error}");
        assert!(
            error.contains("accepted ports [4773, 5673, 8082, 8093, 19006]"),
            "{error}"
        );
        fs::write(path, source)?;
    }
    Ok(())
}

#[test]
fn doctor_accepts_web_extra_authorized_parties() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = parent.path();
    declared_product(root, BROWSER_PORTS)?;
    let path = root.join("backend/crates/dev-ports-product-bin/src/lib.rs");
    let source = fs::read_to_string(&path)?;
    let original = "authorized_parties: Vec::new()";
    assert!(source.contains(original));
    fs::write(
        path,
        source.replace(
            original,
            "authorized_parties: vec![\"http://localhost:8082\".into(), \"http://127.0.0.1:19006\".into()]",
        ),
    )?;
    doctor(root)?;
    Ok(())
}

#[test]
fn exact_web_defaults_reject_other_accepted_browser_ports() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = parent.path();
    declared_product(root, BROWSER_PORTS)?;
    for (relative, original) in [
        ("web/vite.config.ts", "port: 5673"),
        ("web/e2e/playwright.stack.config.ts", "'5673'"),
        ("scripts/pkce-login.py", "localhost:5673"),
    ] {
        let path = root.join(relative);
        let source = fs::read_to_string(&path)?;
        assert!(source.contains(original), "{relative}: {original}");
        for port in [4773, 8093, 8082, 19006] {
            fs::write(
                &path,
                source.replace(original, &original.replace("5673", &port.to_string())),
            )?;
            let error = doctor(root)
                .expect_err("exact web defaults must use ports.web")
                .to_string();
            assert!(error.contains(relative), "{error}");
            assert!(
                error.contains(&format!("expected port 5673, found port {port}")),
                "{error}"
            );
        }
        fs::write(path, source)?;
    }
    Ok(())
}

#[test]
fn web_extra_parses_and_every_declared_web_port_is_an_allowed_origin() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let baseline = parent.path().join("baseline");
    let root = parent.path().join("extra");
    declared_product(&baseline, "web = { host = 5673 }\n")?;
    declared_product(&root, "web = { host = 5673 }\nweb_extra = [8082, 19006]\n")?;
    let manifest = read_manifest(&root)?;
    assert!(matches!(
        manifest.ports.get("web_extra"),
        Some(PortDeclaration::HostList(hosts)) if hosts == &[8082, 19006]
    ));
    let round_trip: baukit_cli::Manifest = toml::from_str(&toml::to_string(&manifest)?)?;
    assert!(matches!(
        round_trip.ports.get("web_extra"),
        Some(PortDeclaration::HostList(hosts)) if hosts == &[8082, 19006]
    ));
    let origin_files = [
        "keycloak/realm.json",
        "keycloak/reconcile.json",
        "config/local.toml",
        "backend/crates/dev-ports-product-bin/src/browser_session.rs",
        "backend/tests/snapshots/integration__config_loader__effective_settings.snap",
    ];
    for relative in origin_files {
        let baseline_source = fs::read_to_string(baseline.join(relative))?;
        let source = fs::read_to_string(root.join(relative))?;
        assert!(baseline_source.contains("5673"), "{relative}");
        for port in ["8082", "19006"] {
            assert!(!baseline_source.contains(port), "{relative}: {port}");
            assert!(source.contains(port), "{relative}: {port}");
        }
    }
    doctor(&root)?;
    Ok(())
}

#[test]
fn web_extra_rejects_empty_duplicate_zero_and_missing_web() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = parent.path();
    generate_new(&options(root))?;
    let path = root.join("baukit.toml");
    let original = fs::read_to_string(&path)?;
    for (declarations, message) in [
        (
            "web = { host = 5673 }\nweb_extra = []",
            "ports.web_extra must not be empty",
        ),
        (
            "web = { host = 5673 }\nweb_extra = [8082, 8082]",
            "ports.web_extra contains duplicate host port 8082",
        ),
        (
            "web = { host = 5673 }\nweb_extra = [0]",
            "ports.web_extra must use nonzero host ports",
        ),
        ("web_extra = [8082]", "ports.web_extra requires ports.web"),
        (
            "web = { host = 5673 }\nweb_extra = { host = 8082 }",
            "ports.web_extra must be a list of host ports",
        ),
        (
            "web = [5673]",
            "ports.web must declare `host` in a port mapping",
        ),
    ] {
        fs::write(&path, format!("{original}\n[ports]\n{declarations}\n"))?;
        let error = doctor(root).expect_err("invalid web_extra").to_string();
        assert!(error.contains(message), "{error}");
        let error = generate_new(&options(root))
            .expect_err("invalid ports must prevent generation")
            .to_string();
        assert!(error.contains(message), "{error}");
    }
    for hosts in ["[65536]", "[-1]", "[\"8082\"]"] {
        fs::write(
            &path,
            format!("{original}\n[ports]\nweb = {{ host = 5673 }}\nweb_extra = {hosts}\n"),
        )?;
        assert!(
            read_manifest(root).is_err(),
            "{hosts} must be u16 host ports"
        );
    }
    Ok(())
}

#[test]
fn web_extra_collides_with_every_effective_host_port() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = parent.path();
    generate_new(&options(root))?;
    let path = root.join("baukit.toml");
    let original = fs::read_to_string(&path)?;
    for (name, port) in [
        ("postgres", 5432),
        ("api", 8080),
        ("ops", 9090),
        ("keycloak", 8081),
        ("fake_provider", 18081),
        ("redis", 6379),
        ("web", 5673),
        ("web_preview", 4773),
        ("metro", 8093),
    ] {
        fs::write(
            &path,
            format!(
                "{original}\n[ports]\nweb = {{ host = 5673 }}\nweb_preview = {{ host = 4773 }}\nmetro = {{ host = 8093 }}\nweb_extra = [19006, {port}]\n"
            ),
        )?;
        let error = doctor(root).expect_err("host collision").to_string();
        assert!(
            error.contains(&format!(
                "ports.web_extra and ports.{name} collide on effective host port {port}"
            )),
            "{error}"
        );
    }
    fs::write(
        &path,
        format!(
            "port_offset = 100\n{original}\n[ports]\nweb = {{ host = 5673 }}\nweb_extra = [8181]\n"
        ),
    )?;
    let error = doctor(root).expect_err("offset host collision").to_string();
    assert!(
        error.contains("ports.keycloak collide on effective host port 8181"),
        "{error}"
    );
    Ok(())
}

#[test]
fn doctor_checks_each_expo_command_including_compound_scripts() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = parent.path();
    declared_product(root, "metro = { host = 8093 }\n")?;
    let path = root.join("mobile/package.json");
    let mut package: serde_json::Value = serde_json::from_str(&fs::read_to_string(&path)?)?;
    for command in ["expo start", "expo run:android", "expo run:ios"] {
        for suffix in [
            "",
            " --port nonsense",
            " --port 8093wrong",
            " --port 8081",
            " --port 8093 --port 8081",
            " --port 8093 && expo start",
            " --port 8093 && expo start --port 8081",
        ] {
            package["scripts"]["port-test"] = format!("{command}{suffix}").into();
            fs::write(&path, serde_json::to_string_pretty(&package)?)?;
            let error = doctor(root)
                .expect_err("every Expo command needs its declared port")
                .to_string();
            assert!(
                error.contains("mobile/package.json scripts.port-test")
                    && error.contains("ports.metro"),
                "{error}"
            );
        }
        package["scripts"]["port-test"] = format!("npx {command} --port=8093").into();
        fs::write(&path, serde_json::to_string_pretty(&package)?)?;
        doctor(root)?;
    }
    Ok(())
}

#[test]
fn doctor_checks_expo_web_commands_against_the_web_port() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = parent.path();
    declared_product(root, "web = { host = 5673 }\nmetro = { host = 8093 }\n")?;
    let path = root.join("mobile/package.json");
    let mut package: serde_json::Value = serde_json::from_str(&fs::read_to_string(&path)?)?;
    for suffix in ["", " --port 9999", " --port 5673 --port 8081"] {
        package["scripts"]["port-test"] = format!("expo start --web{suffix}").into();
        fs::write(&path, serde_json::to_string_pretty(&package)?)?;
        let error = doctor(root)
            .expect_err("the Expo web server needs the declared web port")
            .to_string();
        assert!(
            error.contains("mobile/package.json scripts.port-test") && error.contains("ports.web"),
            "{error}"
        );
    }
    package["scripts"]["port-test"] = "expo start --web --port 5673".into();
    fs::write(&path, serde_json::to_string_pretty(&package)?)?;
    doctor(root)?;
    Ok(())
}

#[test]
fn doctor_accepts_expo_web_commands_on_declared_browser_ports() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = parent.path();
    declared_product(root, BROWSER_PORTS)?;
    let path = root.join("mobile/package.json");
    let mut package: serde_json::Value = serde_json::from_str(&fs::read_to_string(&path)?)?;
    for port in [8093, 19006, 4773] {
        package["scripts"]["port-test"] = format!("expo start --web --port {port}").into();
        fs::write(&path, serde_json::to_string_pretty(&package)?)?;
        doctor(root)?;
    }
    package["scripts"]["port-test"] = "expo start --web --port 9999".into();
    fs::write(&path, serde_json::to_string_pretty(&package)?)?;
    let error = doctor(root)
        .expect_err("an undeclared Expo web port is rejected")
        .to_string();
    assert!(
        error.contains("scripts.port-test") && error.contains("[4773, 5673, 8082, 8093, 19006]"),
        "{error}"
    );
    Ok(())
}

#[test]
fn doctor_checks_metro_forwarding_and_environment_in_scripts_and_makefile() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = parent.path();
    declared_product(root, "metro = { host = 8093 }\n")?;
    fs::create_dir_all(root.join("scripts/nested"))?;
    for relative in [
        "scripts/nested/metro.sh",
        "mobile/scripts/metro.sh",
        "Makefile",
    ] {
        let path = root.join(relative);
        let original = if path.is_file() {
            fs::read_to_string(&path)?
        } else {
            String::new()
        };
        for command in [
            "adb reverse tcp:8093 tcp:8093 # Metro",
            "RCT_METRO_PORT=8093 expo start",
        ] {
            fs::write(&path, format!("{original}\n{command}\n"))?;
            doctor(root)?;
            fs::write(
                &path,
                format!("{original}\n{}\n", command.replace("8093", "8081")),
            )?;
            let error = doctor(root)
                .expect_err("stale Metro script port")
                .to_string();
            assert!(
                error.contains(relative) && error.contains("found port 8081"),
                "{error}"
            );
        }
        fs::write(
            &path,
            format!(
                "{original}\nadb reverse tcp:8093 tcp:8093 && adb reverse tcp:8081 tcp:8081 # Metro\n"
            ),
        )?;
        let error = doctor(root)
            .expect_err("each adb reverse command must agree")
            .to_string();
        assert!(
            error.contains(relative) && error.contains("found port 8081"),
            "{error}"
        );
        fs::write(path, original)?;
    }
    Ok(())
}

#[test]
fn doctor_ignores_adb_reversals_without_a_metro_name() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = parent.path();
    declared_product(root, "metro = { host = 8682 }\n")?;
    fs::create_dir_all(root.join("scripts/qa"))?;
    fs::write(
        root.join("scripts/qa/android-env.sh"),
        r#""$adb" -s "$serial" reverse tcp:8080 "tcp:$api_port" >/dev/null
"$adb" -s "$serial" reverse tcp:8081 "tcp:$keycloak_port" >/dev/null
"$adb" -s "$serial" reverse "tcp:$fake_provider_port" "tcp:$fake_provider_port" >/dev/null
"#,
    )?;
    doctor(root)?;
    Ok(())
}

#[test]
fn doctor_checks_metro_names_before_resolving_makefile_variables() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = parent.path();
    declared_product(root, "metro = { host = 8093 }\n")?;
    let path = root.join("Makefile");
    let original = fs::read_to_string(&path)?;
    for command in [
        "adb reverse tcp:8093 tcp:${METRO_PORT:-8093}",
        "adb reverse tcp:8093 tcp:${metro_port}",
        "adb reverse tcp:8093 tcp:8093 # mEtRo",
        "METRO_PORT := 8093\nadb reverse tcp:8093 tcp:$(METRO_PORT)",
    ] {
        fs::write(&path, format!("{original}\n{command}\n"))?;
        doctor(root)?;
        fs::write(
            &path,
            format!("{original}\n{}\n", command.replace("8093", "8081")),
        )?;
        let error = doctor(root)
            .expect_err("named Metro reversal must match the declared port")
            .to_string();
        assert!(
            error.contains("Makefile")
                && error.contains("ports.metro")
                && error.contains("8093")
                && error.contains("found port 8081"),
            "{error}"
        );
    }
    Ok(())
}

#[test]
fn doctor_skips_dependency_and_cache_directories_in_metro_scan() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = parent.path();
    declared_product(root, "metro = { host = 8093 }\n")?;
    let stale_ports = "adb reverse tcp:8081 tcp:${METRO_PORT:-8081}\nRCT_METRO_PORT=8081\n";
    for base in ["scripts", "mobile/scripts"] {
        for name in ["node_modules", ".git", "target", "__pycache__"] {
            let directory = root.join(base).join("nested").join(name).join("nested");
            fs::create_dir_all(&directory)?;
            fs::write(directory.join("metro.sh"), stale_ports)?;
        }
    }
    doctor(root)?;
    fs::write(root.join("scripts/nested/metro.sh"), stale_ports)?;
    let error = doctor(root)
        .expect_err("ordinary directories must still be checked")
        .to_string();
    assert!(
        error.contains("scripts/nested/metro.sh") && error.contains("found port 8081"),
        "{error}"
    );
    Ok(())
}

#[test]
fn undeclared_dev_ports_are_unchecked_even_with_a_service_offset() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let mut options = options(parent.path());
    options.port_offset = 100;
    let root = generate_new(&options)?;
    for (relative, old, new) in [
        ("web/vite.config.ts", "5173", "5674"),
        ("web/e2e/playwright.config.ts", "4173", "4774"),
        ("keycloak/realm.json", "5173", "5674"),
        ("scripts/pkce-login.py", "5173", "5674"),
        (
            "mobile/package.json",
            "expo start",
            "expo start --port 8081",
        ),
    ] {
        let path = root.join(relative);
        fs::write(&path, fs::read_to_string(&path)?.replace(old, new))?;
    }
    fs::write(
        root.join("scripts/metro.sh"),
        "adb reverse tcp:8081 tcp:8081\nRCT_METRO_PORT=8081\n",
    )?;
    let results = doctor(&root)?;
    assert!(
        !results
            .iter()
            .any(|result| result.contains("declared ports."))
    );
    Ok(())
}

#[test]
fn dev_ports_reject_container_service_zero_and_collisions() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = parent.path();
    generate_new(&options(root))?;
    let path = root.join("baukit.toml");
    let original = fs::read_to_string(&path)?;
    for name in ["web", "web_preview", "metro"] {
        for (field, message) in [
            ("host = 8093, container = 8080", "accepts only `host`"),
            ("host = 8093, service = \"frontend\"", "accepts only `host`"),
            ("host = 0", "host must be nonzero"),
        ] {
            fs::write(
                &path,
                format!("{original}\n[ports]\n{name} = {{ {field} }}\n"),
            )?;
            let error = doctor(root)
                .expect_err("invalid dev port declaration")
                .to_string();
            assert!(
                error.contains(&format!("ports.{name}")) && error.contains(message),
                "{error}"
            );
            assert!(generate_new(&options(root)).is_err());
        }
    }
    for (declarations, names, port) in [
        ("metro = { host = 8081 }", "ports.keycloak", "8081"),
        (
            "metro = { host = 8091 }\nkeycloak = { host = 8091, container = 8080 }",
            "ports.keycloak",
            "8091",
        ),
        ("metro = { host = 8080 }", "ports.api", "8080"),
        ("metro = { host = 9090 }", "ports.ops", "9090"),
        ("metro = { host = 5432 }", "ports.postgres", "5432"),
        ("metro = { host = 6379 }", "ports.redis", "6379"),
        ("metro = { host = 18081 }", "ports.fake_provider", "18081"),
        (
            "metro = { host = 5673 }\nweb = { host = 5673 }",
            "ports.web",
            "5673",
        ),
        (
            "metro = { host = 4773 }\nweb_preview = { host = 4773 }",
            "ports.web_preview",
            "4773",
        ),
        (
            "api = { host = 5432, container = 8080 }",
            "ports.postgres",
            "5432",
        ),
    ] {
        fs::write(&path, format!("{original}\n[ports]\n{declarations}\n"))?;
        let error = doctor(root)
            .expect_err("effective hosts must be unique")
            .to_string();
        assert!(
            error.contains(names) && error.contains(&format!("effective host port {port}")),
            "{error}"
        );
    }
    fs::write(
        &path,
        format!("port_offset = 100\n{original}\n[ports]\nmetro = {{ host = 8181 }}\n"),
    )?;
    let error = doctor(root)
        .expect_err("offset-derived Keycloak collision")
        .to_string();
    assert!(
        error.contains("ports.keycloak") && error.contains("effective host port 8181"),
        "{error}"
    );
    Ok(())
}

#[test]
fn new_and_existing_renders_without_declarations_are_identical() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = parent.path();
    let options = options(root);
    generate_new(&options)?;
    let tree = read_tree(root)?;
    generate_new(&options)?;
    assert_eq!(read_tree(root)?, tree);
    assert!(fs::read_to_string(root.join("web/vite.config.ts"))?.contains("port: 5173"));
    assert!(!fs::read_to_string(root.join("mobile/package.json"))?.contains("--port"));
    Ok(())
}

fn read_tree(root: &Path) -> anyhow::Result<BTreeMap<PathBuf, Vec<u8>>> {
    fn visit(
        root: &Path,
        directory: &Path,
        tree: &mut BTreeMap<PathBuf, Vec<u8>>,
    ) -> anyhow::Result<()> {
        for entry in fs::read_dir(directory)? {
            let path = entry?.path();
            if path.is_dir() {
                visit(root, &path, tree)?;
            } else {
                tree.insert(path.strip_prefix(root)?.to_owned(), fs::read(path)?);
            }
        }
        Ok(())
    }
    let mut tree = BTreeMap::new();
    visit(root, root, &mut tree)?;
    Ok(tree)
}

#[test]
fn missing_dev_port_files_do_not_produce_port_findings() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = parent.path();
    declared_product(
        root,
        "web = { host = 5673 }\nweb_preview = { host = 4773 }\nmetro = { host = 8093 }\n",
    )?;
    for relative in RENDERED_FILES {
        fs::remove_file(root.join(relative))?;
    }
    let error = doctor(root)
        .expect_err("separate expected-file checks still apply")
        .to_string();
    assert!(error.contains("missing"), "{error}");
    assert!(!error.contains("declared ports."), "{error}");
    Ok(())
}

#[test]
fn dev_port_declarations_do_not_shift_with_manifest_offset() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = parent.path();
    let mut options = options(root);
    options.port_offset = 100;
    generate_new(&options)?;
    let path = root.join("baukit.toml");
    fs::write(
        &path,
        fs::read_to_string(&path)?
            + "\n[ports]\nweb = { host = 5673 }\nweb_preview = { host = 4773 }\nmetro = { host = 8093 }\n",
    )?;
    for relative in RENDERED_FILES {
        fs::remove_file(root.join(relative))?;
    }
    options.port_offset = 0;
    generate_new(&options)?;
    doctor(root)?;
    assert!(fs::read_to_string(root.join("scripts/pkce-login.py"))?.contains("localhost:8180/me"));
    assert!(fs::read_to_string(root.join("web/vite.config.ts"))?.contains("port: 5673"));
    assert!(fs::read_to_string(root.join("mobile/package.json"))?.contains("--port 8093"));
    Ok(())
}

#[test]
fn metro_renders_in_every_mobile_auth_flavor() -> anyhow::Result<()> {
    for auth in [
        None,
        Some(AuthProvider::Oidc),
        Some(AuthProvider::Clerk),
        Some(AuthProvider::Workos),
    ] {
        let parent = tempfile::tempdir()?;
        let root = parent.path();
        let mut options = options(root);
        options.components.remove(Component::Backend);
        options.components.remove(Component::Mcp);
        options.components.remove(Component::Web);
        options.auth = auth;
        options.components.insert(Component::Pwa);
        generate_new(&options)?;
        let path = root.join("baukit.toml");
        fs::write(
            &path,
            fs::read_to_string(&path)? + "\n[ports]\nmetro = { host = 8093 }\n",
        )?;
        fs::remove_file(root.join("mobile/package.json"))?;
        fs::remove_file(root.join("mobile/README.md"))?;
        generate_new(&options)?;
        let source = fs::read_to_string(root.join("mobile/package.json"))?;
        for command in [
            "expo start --port 8093",
            "expo run:android --port 8093",
            "expo run:ios --port 8093",
        ] {
            assert!(source.contains(command), "{auth:?}: {command}");
        }
        doctor(root)?;
    }
    Ok(())
}

#[test]
fn re_render_preserves_product_changes_and_reports_port_conflicts() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = parent.path();
    let options = options(root);
    generate_new(&options)?;
    let path = root.join("baukit.toml");
    let manifest = fs::read_to_string(&path)? + "\n[ports]\nweb = { host = 5673 }\n";
    fs::write(&path, &manifest)?;
    let vite = root.join("web/vite.config.ts");
    let source = fs::read_to_string(&vite)? + "// product-owned setting\n";
    fs::write(&vite, &source)?;
    let error = generate_new(&options).expect_err("modified files must remain conflicts");
    assert!(error.to_string().contains("conflict"));
    assert_eq!(fs::read_to_string(vite)?, source);
    assert_eq!(fs::read_to_string(path)?, manifest);
    assert!(fs::read_to_string(root.join("baukit-conflicts.txt"))?.contains("web/vite.config.ts"));
    Ok(())
}

#[test]
fn declaring_one_dev_port_leaves_other_dev_ports_unchecked() -> anyhow::Result<()> {
    for declaration in [
        "web = { host = 5673 }",
        "web_preview = { host = 4773 }",
        "metro = { host = 8093 }",
    ] {
        let parent = tempfile::tempdir()?;
        let root = parent.path();
        declared_product(root, declaration)?;
        for (relative, old, new) in [
            ("web/vite.config.ts", "5173", "5674"),
            ("web/e2e/playwright.config.ts", "4173", "4774"),
            (
                "mobile/package.json",
                "expo start\"",
                "expo start --port 8081\"",
            ),
        ] {
            let path = root.join(relative);
            fs::write(&path, fs::read_to_string(&path)?.replace(old, new))?;
        }
        doctor(root)?;
    }
    Ok(())
}

#[test]
fn seeded_manifest_renders_dev_ports_and_keycloak_without_backend_offset() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let source = parent.path().join("source");
    generate_new(&options(&source))?;
    let manifest = fs::read_to_string(source.join("baukit.toml"))?
        + "\n[ports]\nweb = { host = 5673 }\nweb_preview = { host = 4773 }\nmetro = { host = 8093 }\nkeycloak = { host = 8091, container = 8080 }\n";
    let root = parent.path().join("rendered");
    fs::create_dir(&root)?;
    fs::write(root.join("baukit.toml"), &manifest)?;
    let options = options(&root);
    generate_new(&options)?;
    doctor(&root)?;
    assert_eq!(fs::read_to_string(root.join("baukit.toml"))?, manifest);
    assert!(fs::read_to_string(root.join("compose.yaml"))?.contains("8091:8080"));
    assert!(fs::read_to_string(root.join("web/e2e/stack/keycloak.ts"))?.contains("localhost:8091"));
    assert!(
        fs::read_to_string(root.join("mobile/package.json"))?.contains("expo start --port 8093")
    );
    Ok(())
}

#[test]
fn external_oidc_still_checks_explicit_backend_browser_origins() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = parent.path();
    declared_product(root, "web = { host = 5673 }\n")?;
    configure_authorized_origins(root)?;
    fs::write(
        root.join("config/local.toml"),
        "[auth]\nissuer = \"https://identity.example.com/realms/dev-ports-product\"\n",
    )?;
    doctor(root)?;
    let path = root.join("backend/crates/dev-ports-product-bin/src/lib.rs");
    fs::write(
        &path,
        fs::read_to_string(&path)?.replace("localhost:5673", "localhost:5674"),
    )?;
    let error = doctor(root)
        .expect_err("external OIDC must still use the declared web origin")
        .to_string();
    assert!(
        error.contains("-bin/src/lib.rs") && error.contains("found port 5674"),
        "{error}"
    );
    Ok(())
}

const SUITE_REALM_PORTS: &str =
    "keycloak = { host = 8091, container = 8080 }\nkeycloak_extra = [8181, 8182]\n";

fn seeded_product(root: &Path, declarations: &str) -> anyhow::Result<()> {
    let source = root.join("source");
    generate_new(&options(&source))?;
    let manifest = fs::read_to_string(source.join("baukit.toml"))? + "\n[ports]\n" + declarations;
    fs::remove_dir_all(source)?;
    fs::write(root.join("baukit.toml"), manifest)?;
    generate_new(&options(root))?;
    Ok(())
}

fn add_suite_issuer(root: &Path) -> anyhow::Result<()> {
    let path = root.join("web/.env.example");
    let source = fs::read_to_string(&path)?;
    fs::write(
        path,
        source + "BAUKIT_WEB_SUITE_ISSUER=http://localhost:8181/realms/suite\n",
    )?;
    Ok(())
}

#[test]
fn doctor_accepts_issuers_on_keycloak_extra_ports() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = parent.path();
    seeded_product(root, SUITE_REALM_PORTS)?;
    add_suite_issuer(root)?;
    doctor(root)?;
    Ok(())
}

#[test]
fn doctor_rejects_a_second_issuer_port_outside_keycloak_extra() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = parent.path();
    seeded_product(root, &SUITE_REALM_PORTS.replace("8181, 8182", "8182"))?;
    add_suite_issuer(root)?;
    let error = doctor(root)
        .expect_err("an undeclared issuer port must fail")
        .to_string();
    assert!(
        error.contains("generated file `web/.env.example`"),
        "{error}"
    );
    Ok(())
}

#[test]
fn keycloak_extra_rejects_empty_duplicate_zero_and_colliding_ports() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = parent.path();
    generate_new(&options(root))?;
    let path = root.join("baukit.toml");
    let original = fs::read_to_string(&path)?;
    for (declaration, message) in [
        (
            "keycloak_extra = []",
            "ports.keycloak_extra must not be empty",
        ),
        (
            "keycloak_extra = [8181, 8181]",
            "ports.keycloak_extra contains duplicate host port 8181",
        ),
        (
            "keycloak_extra = [0]",
            "ports.keycloak_extra must use nonzero host ports",
        ),
        (
            "keycloak_extra = [8081]",
            "ports.keycloak_extra and ports.keycloak collide on effective host port 8081",
        ),
        (
            "keycloak_extra = { host = 8181 }",
            "ports.keycloak_extra must be a list of host ports",
        ),
    ] {
        fs::write(&path, format!("{original}\n[ports]\n{declaration}\n"))?;
        let error = doctor(root)
            .expect_err("invalid keycloak_extra")
            .to_string();
        assert!(error.contains(message), "{error}");
    }
    Ok(())
}

// CLERK_PORTS declares keycloak 8281, so the rendered QA default is 8281 + 10000.
const QA_KEYCLOAK_DEFAULT: &str = "${BAUKIT_QA_KEYCLOAK_PORT:-18281}";
const QA_KEYCLOAK_SCRIPTS: [&str; 5] = [
    "mobile/scripts/qa/docker-compose.qa.yml",
    "mobile/scripts/qa/services.sh",
    "mobile/scripts/qa/build-android.sh",
    "mobile/scripts/qa/build-ios.sh",
    "mobile/scripts/qa/android-env.sh",
];

fn clerk_product(root: &Path, declarations: &str) -> anyhow::Result<()> {
    let clerk = |directory: &Path| NewOptions {
        auth: Some(AuthProvider::Clerk),
        ..options(directory)
    };
    let source = root.join("source");
    generate_new(&clerk(&source))?;
    let manifest = fs::read_to_string(source.join("baukit.toml"))? + "\n[ports]\n" + declarations;
    fs::remove_dir_all(source)?;
    fs::write(root.join("baukit.toml"), manifest)?;
    generate_new(&clerk(root))?;
    Ok(())
}

fn use_qa_keycloak_port(root: &Path, port: u16) -> anyhow::Result<()> {
    use_qa_keycloak_expansion(root, &format!("${{BAUKIT_QA_KEYCLOAK_PORT:-{port}}}"))
}

fn use_qa_keycloak_expansion(root: &Path, expansion: &str) -> anyhow::Result<()> {
    for relative in QA_KEYCLOAK_SCRIPTS {
        let path = root.join(relative);
        let source = fs::read_to_string(&path)?;
        assert!(source.contains(QA_KEYCLOAK_DEFAULT), "{relative}");
        fs::write(path, source.replace(QA_KEYCLOAK_DEFAULT, expansion))?;
    }
    Ok(())
}

const CLERK_PORTS: &str =
    "keycloak = { host = 8281, container = 8080 }\nkeycloak_extra = [24003]\n";

#[test]
fn doctor_accepts_the_bundled_qa_keycloak_port() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    clerk_product(parent.path(), CLERK_PORTS)?;
    doctor(parent.path())?;
    Ok(())
}

#[test]
fn doctor_accepts_a_qa_keycloak_on_a_declared_port() -> anyhow::Result<()> {
    for port in [8281, 24003, 18081] {
        let parent = tempfile::tempdir()?;
        clerk_product(parent.path(), CLERK_PORTS)?;
        use_qa_keycloak_port(parent.path(), port)?;
        doctor(parent.path())?;
    }
    Ok(())
}

#[test]
fn doctor_rejects_a_qa_keycloak_on_an_undeclared_port() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    clerk_product(parent.path(), CLERK_PORTS)?;
    use_qa_keycloak_port(parent.path(), 24004)?;
    let error = doctor(parent.path())
        .expect_err("an undeclared QA Keycloak port must fail")
        .to_string();
    assert!(
        error.contains("mobile/scripts/qa/services.sh") && error.contains("18081"),
        "{error}"
    );
    Ok(())
}

#[test]
fn doctor_accepts_a_product_keycloak_port_variable_with_a_declared_default() -> anyhow::Result<()> {
    for expansion in [
        "${TIEFGANG_KEYCLOAK_PORT:-8281}",
        "${TIEFGANG_KEYCLOAK_PORT:-${BAUKIT_QA_KEYCLOAK_PORT:-8281}}",
        "${QA2_KEYCLOAK_PORT:-24003}",
    ] {
        let parent = tempfile::tempdir()?;
        clerk_product(parent.path(), CLERK_PORTS)?;
        use_qa_keycloak_expansion(parent.path(), expansion)?;
        doctor(parent.path()).map_err(|error| anyhow::anyhow!("{expansion}: {error}"))?;
    }
    Ok(())
}

#[test]
fn doctor_rejects_a_product_keycloak_port_variable_without_a_declared_default() -> anyhow::Result<()>
{
    for expansion in [
        "${TIEFGANG_KEYCLOAK_PORT:-24004}",
        "${TIEFGANG_KEYCLOAK_PORT:-${BAUKIT_QA_KEYCLOAK_PORT:-24004}}",
        "${TIEFGANG_KEYCLOAK_PORT:-${KEYCLOAK}}",
        "${tiefgang_KEYCLOAK_PORT:-8281}",
        "${TIEFGANG_PORT:-8281}",
        "8281",
    ] {
        let parent = tempfile::tempdir()?;
        clerk_product(parent.path(), CLERK_PORTS)?;
        use_qa_keycloak_expansion(parent.path(), expansion)?;
        let error = doctor(parent.path())
            .err()
            .ok_or_else(|| anyhow::anyhow!("{expansion} must fail"))?
            .to_string();
        assert!(
            error.contains("mobile/scripts/qa/services.sh"),
            "{expansion}: {error}"
        );
    }
    Ok(())
}

#[test]
fn realm_callback_follows_the_declared_local_callback_port() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = parent.path();
    clerk_product(
        root,
        "web = { host = 5673 }\nlocal_callback = { host = 18990 }\n",
    )?;
    for relative in [
        "keycloak/realm.json",
        "keycloak/reconcile.json",
        "backend/tests/local_realm.rs",
    ] {
        let source = fs::read_to_string(root.join(relative))?;
        assert!(
            source.contains("http://127.0.0.1:18990/callback") && !source.contains("18890"),
            "{relative}"
        );
    }
    doctor(root)?;
    let path = root.join("keycloak/realm.json");
    fs::write(
        &path,
        fs::read_to_string(&path)?.replace("127.0.0.1:18990/callback", "127.0.0.1:18890/callback"),
    )?;
    let error = doctor(root)
        .expect_err("an undeclared callback port must fail")
        .to_string();
    assert!(
        error.contains("keycloak/realm.json") && error.contains("found port 18890"),
        "{error}"
    );
    Ok(())
}

#[test]
fn realm_callback_defaults_to_18890_with_a_declared_web_port() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = parent.path();
    clerk_product(root, "web = { host = 5673 }\n")?;
    assert!(
        fs::read_to_string(root.join("keycloak/realm.json"))?
            .contains("http://127.0.0.1:18890/callback")
    );
    doctor(root)?;
    Ok(())
}

#[test]
fn doctor_requires_every_template_gate_step_for_the_capabilities() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = parent.path();
    generate_new(&NewOptions {
        auth: Some(AuthProvider::Clerk),
        quality: QualityProfile::Strict,
        issued_on: None,
        ..options(root)
    })?;
    doctor(root)?;
    let path = root.join("scripts/quality-gate.sh");
    let source = fs::read_to_string(&path)?;
    let without_step: String = source
        .split_inclusive('\n')
        .filter(|line| !line.starts_with("expo-doctor mobile "))
        .collect();
    assert_ne!(source, without_step);
    fs::write(&path, without_step)?;
    let error = doctor(root)
        .expect_err("a gate without expo-doctor must fail")
        .to_string();
    assert!(
        error.contains("lacks template steps for the declared capabilities: expo-doctor"),
        "{error}"
    );
    Ok(())
}

fn drop_vite_web_client(root: &Path, expo_routes: bool) -> anyhow::Result<()> {
    let package_path = root.join("web/package.json");
    let mut package: serde_json::Value = serde_json::from_str(&fs::read_to_string(&package_path)?)?;
    let dependencies = package
        .get_mut("dependencies")
        .and_then(serde_json::Value::as_object_mut)
        .ok_or_else(|| anyhow::anyhow!("web/package.json has no dependencies"))?;
    dependencies.remove("@baukit/auth-web");
    if expo_routes {
        dependencies.insert("expo-router".to_owned(), "57.0.30".into());
        dependencies.insert("@baukit/auth-native".to_owned(), "0.18.1".into());
        dependencies.insert("@clerk/expo".to_owned(), "3.0.0".into());
    }
    fs::write(package_path, serde_json::to_string_pretty(&package)?)?;
    fs::remove_file(root.join("web/src/api.ts"))?;
    fs::remove_file(root.join("web/src/runtime-config.ts"))?;
    Ok(())
}

fn drop_oidc_web_client(root: &Path, expo_routes: bool) -> anyhow::Result<()> {
    generate_new(&options(root))?;
    drop_vite_web_client(root, expo_routes)?;
    for relative in [
        "web/src/auth.ts",
        "web/src/auth.test.ts",
        "web/src/local-data.ts",
        "web/src/persistence-lifecycle.ts",
    ] {
        fs::remove_file(root.join(relative))?;
    }
    Ok(())
}

#[test]
fn doctor_accepts_an_oidc_expo_web_build_without_the_vite_auth_files() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    drop_oidc_web_client(parent.path(), true)?;
    doctor(parent.path())?;
    Ok(())
}

#[test]
fn doctor_requires_the_vite_auth_files_for_an_oidc_vite_web_app() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    drop_oidc_web_client(parent.path(), false)?;
    let error = doctor(parent.path())
        .expect_err("an OIDC Vite web app without its auth files must fail")
        .to_string();
    assert!(error.contains("web/src/auth.ts"), "{error}");
    Ok(())
}

#[test]
fn doctor_accepts_an_expo_web_build_without_the_vite_client() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    clerk_product(parent.path(), CLERK_PORTS)?;
    drop_vite_web_client(parent.path(), true)?;
    doctor(parent.path())?;
    Ok(())
}

#[test]
fn doctor_requires_the_vite_client_for_a_vite_web_app() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    clerk_product(parent.path(), CLERK_PORTS)?;
    drop_vite_web_client(parent.path(), false)?;
    let error = doctor(parent.path())
        .expect_err("a Vite web app without its client must fail")
        .to_string();
    assert!(error.contains("missing web_api wiring"), "{error}");
    assert!(error.contains("web/src/runtime-config.ts"), "{error}");
    assert!(error.contains("`@baukit/auth-web`"), "{error}");
    Ok(())
}

#[test]
fn doctor_accepts_the_web_api_client_in_another_file() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = parent.path();
    clerk_product(root, CLERK_PORTS)?;
    fs::create_dir_all(root.join("web/src/http"))?;
    fs::rename(
        root.join("web/src/api.ts"),
        root.join("web/src/http/client.ts"),
    )?;
    doctor(root)?;
    Ok(())
}

#[test]
fn doctor_requires_the_web_api_client_to_pass_the_trace_context() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = parent.path();
    clerk_product(root, CLERK_PORTS)?;
    let path = root.join("web/src/api.ts");
    let source = fs::read_to_string(&path)?;
    fs::write(
        &path,
        source.replace("traceparentProvider: telemetry.traceparentProvider,", ""),
    )?;
    let error = doctor(root)
        .expect_err("a web API client without the trace context must fail")
        .to_string();
    assert!(error.contains("missing web_api wiring"), "{error}");
    Ok(())
}
