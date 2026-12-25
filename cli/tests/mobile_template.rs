#![cfg(all(test, unix))]
use anyhow::Context as _;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};

use baukit_cli::{
    AuthProvider, Component, Components, NewOptions, QualityProfile, doctor, generate_new,
};

fn mobile_options(parent: &Path, name: &str, auth: Option<AuthProvider>) -> NewOptions {
    NewOptions {
        name: name.to_owned(),
        directory: parent.to_path_buf(),
        components: Components::from([Component::Backend, Component::Mobile]),
        auth,
        force: false,
        into_existing: false,
        resolve_lockfiles: false,
        baukit_path: None,
        port_offset: 0,
        quality: QualityProfile::Strict,
        issued_on: None,
    }
}

fn package_script(root: &Path, name: &str) -> anyhow::Result<String> {
    let package: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(root.join("mobile/package.json"))?)?;
    package
        .get("scripts")
        .and_then(|scripts| scripts.get(name))
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| anyhow::anyhow!("mobile/package.json has no `{name}` script"))
}

fn node_test_files(root: &Path) -> anyhow::Result<Vec<String>> {
    let mut files = fs::read_dir(root.join("mobile/scripts"))?
        .map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()))
        .collect::<anyhow::Result<Vec<_>>>()?;
    files.retain(|name| name.ends_with(".test.mjs"));
    files.sort();
    Ok(files)
}

#[test]
fn mobile_test_scripts_cover_every_node_test() -> anyhow::Result<()> {
    for auth in [None, Some(AuthProvider::Oidc), Some(AuthProvider::Clerk)] {
        let parent = tempfile::tempdir()?;
        let root = generate_new(&mobile_options(parent.path(), "node-tests", auth))?;
        let command = package_script(&root, "test:scripts")?;
        let files = node_test_files(&root)?;
        assert!(!files.is_empty());
        for file in &files {
            assert!(
                command.contains(&format!("scripts/{file}")),
                "{auth:?}: {file} missing from `{command}`"
            );
        }
        assert_eq!(
            package_script(&root, "test")?,
            "jest --ci && pnpm run test:scripts"
        );
    }
    Ok(())
}

fn gate_function(gate: &str, name: &str) -> anyhow::Result<String> {
    let start = gate
        .find(&format!("{name}() {{"))
        .ok_or_else(|| anyhow::anyhow!("{name} missing"))?;
    let end = gate[start..]
        .find("\n}\n")
        .ok_or_else(|| anyhow::anyhow!("{name} unterminated"))?;
    Ok(gate[start..start + end + 3].to_owned())
}

fn fake_corepack(directory: &Path) -> anyhow::Result<PathBuf> {
    let path = directory.join("corepack");
    fs::write(&path, "#!/bin/sh\necho \"$*\"\n")?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
    Ok(path)
}

fn git(root: &Path, arguments: &[&str]) -> anyhow::Result<()> {
    let status = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(arguments)
        .current_dir(root)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .status()?;
    anyhow::ensure!(status.success(), "git {arguments:?} failed");
    Ok(())
}

/// Runs the generated `step_mobile_unit` and returns the commands it gave to corepack.
fn mobile_unit_commands(root: &Path, tools: &Path, mode: &str) -> anyhow::Result<Vec<String>> {
    let gate = fs::read_to_string(root.join("scripts/quality-gate.sh"))?;
    let functions = gate_function(&gate, "changed_since_base")?
        + &gate_function(&gate, "deleted_since_base")?
        + &gate_function(&gate, "step_mobile_unit")?;
    let script = format!(
        "set -eu\npnpm_package=pnpm workers=2 gate_mode={mode} BAUKIT_GATE_BASE=main gate_log_dir={}\ncount() {{ :; }}\nrun_node_tests() {{ shift; \"$@\"; }}\n{functions}step_mobile_unit\n",
        tools.display()
    );
    let output = Command::new("sh")
        .args(["-c", &script])
        .current_dir(root)
        .env(
            "PATH",
            format!("{}:{}", tools.display(), std::env::var("PATH")?),
        )
        .output()?;
    anyhow::ensure!(
        output.status.success(),
        "{mode}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?
        .lines()
        .map(str::to_owned)
        .collect())
}

#[test]
fn mobile_unit_gate_step_runs_the_node_tests_in_both_modes() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = generate_new(&mobile_options(parent.path(), "unit-gate", None))?;
    let tools = tempfile::tempdir()?;
    fake_corepack(tools.path())?;
    git(&root, &["init", "-q", "-b", "main"])?;
    git(&root, &["add", "-A"])?;
    git(&root, &["commit", "-qm", "base"])?;
    for (mode, changed, expected) in [
        ("full", "mobile/src/cart.ts", "run test:coverage"),
        (
            "affected",
            "mobile/src/cart.ts",
            "exec jest --changedSince=main",
        ),
        (
            "affected",
            "mobile/babel.config.js",
            "exec jest --maxWorkers=2",
        ),
    ] {
        fs::write(root.join(changed), "// changed\n")?;
        let commands = mobile_unit_commands(&root, tools.path(), mode)?;
        let [node_tests, jest] = commands.as_slice() else {
            anyhow::bail!("{mode} {changed}: {commands:?}");
        };
        assert_eq!(node_tests, "pnpm --dir mobile run test:scripts");
        assert!(jest.contains(expected), "{mode} {changed}: {jest}");
    }
    Ok(())
}

fn step_key(step: &serde_yaml_ng::Value) -> String {
    match step {
        serde_yaml_ng::Value::String(command) => command.clone(),
        serde_yaml_ng::Value::Mapping(mapping) => mapping
            .iter()
            .next()
            .map(|(command, argument)| {
                let argument = argument
                    .get("id")
                    .unwrap_or(argument)
                    .as_str()
                    .unwrap_or_default();
                format!("{} {argument}", command.as_str().unwrap_or_default())
            })
            .unwrap_or_default(),
        _ => String::new(),
    }
}

#[test]
fn keycloak_sign_in_flows_hide_the_keyboard_after_each_field() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = generate_new(&mobile_options(
        parent.path(),
        "maestro-login",
        Some(AuthProvider::Oidc),
    ))?;
    let mut sign_in_flows = 0;
    let maestro = root.join("mobile/.maestro");
    for entry in fs::read_dir(&maestro)?.chain(fs::read_dir(maestro.join("shared"))?) {
        let path = entry?.path();
        if path.is_dir() {
            continue;
        }
        let source = fs::read_to_string(path)?;
        let Some(flow) = source.split("\n---\n").nth(1) else {
            continue;
        };
        let steps: Vec<serde_yaml_ng::Value> = serde_yaml_ng::from_str(flow)?;
        let keys = steps.iter().map(step_key).collect::<Vec<_>>();
        let Some(login) = keys.iter().position(|key| key == "tapOn kc-login") else {
            continue;
        };
        sign_in_flows += 1;
        let username = keys
            .iter()
            .position(|key| key == "tapOn username")
            .ok_or_else(|| anyhow::anyhow!("no username tap"))?;
        assert_eq!(
            keys[username..=login],
            [
                "tapOn username",
                "inputText test",
                "hideKeyboard",
                "tapOn password",
                "inputText development-password",
                "hideKeyboard",
                "tapOn kc-login",
            ]
        );
    }
    assert_eq!(sign_in_flows, 1);
    Ok(())
}

const QA_SHELL_SCRIPTS: [&str; 6] = [
    "services.sh",
    "android-env.sh",
    "build-android.sh",
    "build-ios.sh",
    "ios-env.sh",
    "run-maestro.sh",
];
const LOCAL_HOOKS_SOURCE: &str = "|| source \"$local_hooks\"\n";

fn offset_product(parent: &Path, offset: u32) -> anyhow::Result<PathBuf> {
    let mut options = mobile_options(parent, "qa-ports", Some(AuthProvider::Oidc));
    options.port_offset = offset;
    generate_new(&options)
}

fn qa_port_probe(
    root: &Path,
    script: &str,
    local_hooks: &str,
    environment: &[(&str, &str)],
) -> anyhow::Result<String> {
    let qa = root.join("mobile/scripts/qa");
    let source = fs::read_to_string(qa.join(script))?;
    let end = source
        .find(LOCAL_HOOKS_SOURCE)
        .ok_or_else(|| anyhow::anyhow!("{script} does not source local.sh"))?
        + LOCAL_HOOKS_SOURCE.len();
    let probe = qa.join(format!("probe-{script}"));
    fs::write(
        &probe,
        format!(
            "{}printf '%s %s\\n' \"$api_port\" \"$keycloak_port\"\n",
            &source[..end]
        ),
    )?;
    fs::write(qa.join("local.sh"), local_hooks)?;
    let tools = tempfile::tempdir()?;
    fs::write(tools.path().join("maestro"), "#!/bin/sh\n")?;
    fs::set_permissions(
        tools.path().join("maestro"),
        fs::Permissions::from_mode(0o700),
    )?;
    let mut command = Command::new("bash");
    command.arg(&probe).env(
        "PATH",
        format!("{}:{}", tools.path().display(), std::env::var("PATH")?),
    );
    for variable in ["BAUKIT_QA_API_PORT", "BAUKIT_QA_KEYCLOAK_PORT"] {
        command.env_remove(variable);
    }
    command.envs(environment.iter().copied());
    let output = command.output()?;
    fs::remove_file(probe)?;
    anyhow::ensure!(
        output.status.success(),
        "{script}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

#[test]
fn mobile_qa_ports_follow_the_product_port_offset() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = offset_product(parent.path(), 400)?;
    let qa = root.join("mobile/scripts/qa");
    let compose = fs::read_to_string(qa.join("docker-compose.qa.yml"))?;
    for expansion in [
        "${BAUKIT_QA_POSTGRES_PORT:-15832}",
        "${BAUKIT_QA_REDIS_PORT:-16779}",
        "${BAUKIT_QA_KEYCLOAK_PORT:-18481}",
    ] {
        assert!(compose.contains(expansion), "{expansion}");
    }
    let services = fs::read_to_string(qa.join("services.sh"))?;
    assert!(services.contains("${BAUKIT_QA_OPS_PORT:-19490}"));
    for fixed in ["15432", "16379", "18080", "19090", "18081"] {
        for file in QA_SHELL_SCRIPTS
            .iter()
            .chain(&["docker-compose.qa.yml", "local.sh.example"])
        {
            let source = fs::read_to_string(qa.join(file))?;
            assert!(!source.contains(fixed), "{file} still names {fixed}");
        }
        let readme = fs::read_to_string(root.join("mobile/README.md"))?;
        assert!(!readme.contains(fixed), "README names {fixed}");
    }
    for script in QA_SHELL_SCRIPTS {
        assert_eq!(qa_port_probe(&root, script, "", &[])?, "18480 18481");
    }
    Ok(())
}

#[test]
fn mobile_qa_port_overrides_win_over_the_derived_defaults() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = offset_product(parent.path(), 400)?;
    let leitbild_style = "export api_port=\"${BAUKIT_QA_API_PORT:-24200}\"\nexport keycloak_port=\"${BAUKIT_QA_KEYCLOAK_PORT:-24203}\"\n";
    let environment = [
        ("BAUKIT_QA_API_PORT", "21000"),
        ("BAUKIT_QA_KEYCLOAK_PORT", "21001"),
    ];
    for script in QA_SHELL_SCRIPTS {
        assert_eq!(
            qa_port_probe(&root, script, "", &environment)?,
            "21000 21001"
        );
        assert_eq!(
            qa_port_probe(&root, script, leitbild_style, &[])?,
            "24200 24203"
        );
        assert_eq!(
            qa_port_probe(&root, script, leitbild_style, &environment)?,
            "21000 21001"
        );
    }
    Ok(())
}

#[test]
fn mobile_qa_api_signs_in_and_deletes_accounts_at_the_same_keycloak() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let options = mobile_options(parent.path(), "qa-erasure", Some(AuthProvider::Oidc));
    let root = generate_new(&options)?;
    let services = fs::read_to_string(root.join("mobile/scripts/qa/services.sh"))?;
    let address = |setting: &str| {
        services
            .lines()
            .find_map(|line| line.split_once(setting))
            .map(|(_, value)| value.trim_matches(['=', '"']).to_owned())
    };
    let issuer = address("__AUTH__ISSUER").context("no issuer")?;
    let admin = address("__AUTH__IDENTITY_ADMIN_BASE_URL").context("no admin address")?;
    assert_eq!(admin, "http://localhost:${keycloak_port}");
    assert_eq!(issuer, format!("{admin}/realms/qa-erasure"));
    Ok(())
}

#[test]
fn doctor_accepts_the_derived_qa_keycloak_port() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let mut options = mobile_options(parent.path(), "qa-doctor", Some(AuthProvider::Clerk));
    options.port_offset = 400;
    let root = generate_new(&options)?;
    let services = fs::read_to_string(root.join("mobile/scripts/qa/services.sh"))?;
    assert!(services.contains("${BAUKIT_QA_KEYCLOAK_PORT:-18481}"));
    baukit_cli::doctor(&root)?;
    Ok(())
}

#[test]
fn doctor_warns_about_qa_ports_pinned_to_the_old_template_defaults() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let mut options = mobile_options(parent.path(), "qa-pinned", Some(AuthProvider::Clerk));
    options.port_offset = 400;
    let root = generate_new(&options)?;
    fs::write(
        root.join("mobile/scripts/qa/local.sh"),
        "postgres_port=15432\nkeycloak_port=18081\n",
    )?;
    let notes = baukit_cli::doctor(&root)?
        .into_iter()
        .filter(|finding| finding.starts_with("note: warning:") && finding.contains(" pins `"))
        .collect::<Vec<_>>();
    assert_eq!(notes.len(), 2, "{notes:?}");
    assert!(notes.iter().any(
        |note| note.contains("pins `postgres_port` to 15432") && note.contains("default 15832")
    ));
    assert!(notes.iter().any(
        |note| note.contains("pins `keycloak_port` to 18081") && note.contains("default 18481")
    ));
    Ok(())
}

#[test]
fn doctor_warns_about_the_template_label_until_the_product_replaces_it() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let options = mobile_options(parent.path(), "label", Some(AuthProvider::Clerk));
    let root = generate_new(&options)?;
    let screens = [
        "mobile/app/(auth)/sign-in.tsx",
        "mobile/app/(tabs)/index.tsx",
    ];
    let labels = |results: Vec<String>| {
        results
            .into_iter()
            .filter(|finding| finding.contains("template label"))
            .collect::<Vec<_>>()
    };
    let notes = labels(baukit_cli::doctor(&root)?);
    assert_eq!(notes.len(), screens.len(), "{notes:?}");
    for screen in screens {
        assert!(
            notes
                .iter()
                .any(|note| note.starts_with("note: warning:") && note.contains(screen)),
            "{notes:?}"
        );
        let path = root.join(screen);
        fs::write(
            &path,
            fs::read_to_string(&path)?.replace("BAUKIT MOBILE", "ACME"),
        )?;
    }
    assert!(labels(baukit_cli::doctor(&root)?).is_empty());
    Ok(())
}

#[test]
fn quality_gate_docs_name_the_emulator_gpu_settings_and_chrome_evidence() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = generate_new(&mobile_options(parent.path(), "qa-docs", None))?;
    let docs = fs::read_to_string(root.join("docs/quality-gate.md"))?;
    let android_env = fs::read_to_string(root.join("mobile/scripts/qa/android-env.sh"))?;
    let run_maestro = fs::read_to_string(root.join("mobile/scripts/qa/run-maestro.sh"))?;
    assert!(android_env.contains("${BAUKIT_QA_ANDROID_GPU:-swiftshader_indirect}"));
    assert!(android_env.contains("emulator_features=\"-Vulkan\""));
    assert!(run_maestro.contains("chrome-version-$device.txt"));
    for fact in [
        "`BAUKIT_QA_ANDROID_GPU`",
        "`-feature -Vulkan`",
        "`chrome-version-<device>.txt`",
        "`logcat-<device>.txt`",
    ] {
        assert!(docs.contains(fact), "docs/quality-gate.md lacks {fact}");
    }
    Ok(())
}

#[test]
fn doctor_requires_mobile_limits_only_without_auth() -> anyhow::Result<()> {
    for auth in [None, Some(AuthProvider::Oidc)] {
        let parent = tempfile::tempdir()?;
        let mut options = mobile_options(parent.path(), "client-limits", auth);
        options.components.insert(Component::Web);
        options.baukit_path = Some(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../rust"));
        let root = generate_new(&options)?;
        assert!(!root.join("web/src/limits.ts").exists());
        let limits = root.join("mobile/src/domain/limits.ts");
        assert_eq!(limits.exists(), auth.is_none());
        doctor(&root)?;
        if auth.is_none() {
            fs::remove_file(limits)?;
            let failure = doctor(&root).expect_err("a missing limits file fails");
            assert!(format!("{failure:#}").contains("mobile/src/domain/limits.ts"));
        }
    }
    Ok(())
}

#[test]
fn mobile_typecheck_keeps_the_route_types_but_not_the_expo_web_style_types() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = generate_new(&mobile_options(parent.path(), "typed-routes", None))?;
    let tsconfig: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(root.join("mobile/tsconfig.json"))?)?;
    let list = |key: &str| -> Vec<String> {
        tsconfig
            .get(key)
            .and_then(serde_json::Value::as_array)
            .map(|entries| {
                entries
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    };
    // `expo customize tsconfig.json` adds both entries back when `include` lacks them.
    assert!(list("include").contains(&".expo/types/**/*.ts".to_owned()));
    assert!(list("include").contains(&"expo-env.d.ts".to_owned()));
    assert_eq!(list("exclude"), ["expo-env.d.ts"]);
    Ok(())
}
