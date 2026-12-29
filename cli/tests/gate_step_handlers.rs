#![cfg(all(test, unix))]
use std::{path::Path, process::Command};

use baukit_cli::{AuthProvider, Component, Components, NewOptions, QualityProfile, generate_new};

fn strict_options(
    parent: &Path,
    components: &[Component],
    auth: Option<AuthProvider>,
) -> NewOptions {
    NewOptions {
        name: "gate-steps".to_owned(),
        directory: parent.to_path_buf(),
        components: Components::from_iter(components.iter().copied()),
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

/// A shell in the product at `root` that writes its gate reports there, also when a gate runs this test.
pub(crate) fn product_shell(root: &Path) -> Command {
    let mut shell = Command::new("sh");
    shell
        .current_dir(root)
        .env_remove("BAUKIT_GATE_COUNTS")
        .env_remove("BAUKIT_GATE_LOG_DIR");
    shell
}

pub(crate) fn gate(root: &Path, args: &[&str]) -> anyhow::Result<std::process::Output> {
    Ok(product_shell(root)
        .arg("scripts/quality-gate.sh")
        .args(args)
        .output()?)
}

/// The steps whose installed packages, builds, reports or running emulators a later step uses.
const STEPS_WITH_OUTPUT: [&str; 7] = [
    "openapi",
    "web-install",
    "web-build",
    "playwright",
    "mobile-install",
    "android-build",
    "android-boot",
];

fn steps_after(steps: &str) -> impl Iterator<Item = (&str, &str)> {
    steps
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>())
        .filter_map(|fields| Some((*fields.first()?, *fields.get(2)?)))
        .flat_map(|(name, after)| after.split(',').map(move |earlier| (name, earlier)))
        .filter(|(_, earlier)| *earlier != "-")
}

fn runs_after(steps: &str, name: &str, earlier: &str) -> bool {
    steps
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>())
        .filter(|fields| fields.first() == Some(&name))
        .filter_map(|fields| fields.get(2).copied())
        .flat_map(|after| after.split(','))
        .any(|step| step == earlier || (step != "-" && runs_after(steps, step, earlier)))
}

#[test]
fn every_listed_gate_step_has_a_handler_and_mobile_steps_follow_the_install() -> anyhow::Result<()>
{
    let flavors: [(&[Component], Option<AuthProvider>); 3] = [
        (
            &[
                Component::Backend,
                Component::Web,
                Component::Mobile,
                Component::Mcp,
            ],
            Some(AuthProvider::Clerk),
        ),
        (
            &[Component::Backend, Component::Mobile],
            Some(AuthProvider::Oidc),
        ),
        (&[Component::Mobile], None),
    ];
    for (components, auth) in flavors {
        let parent = tempfile::tempdir()?;
        let root = generate_new(&strict_options(parent.path(), components, auth))?;
        let listing = gate(&root, &["--list-steps"])?;
        assert!(
            listing.status.success(),
            "{components:?} {auth:?}: {listing:?}"
        );
        let script = std::fs::read_to_string(root.join("scripts/quality-gate.sh"))?;
        let steps = String::from_utf8(listing.stdout)?;
        for name in steps
            .lines()
            .filter_map(|line| line.split_whitespace().next())
        {
            let handler = format!("\nstep_{}() {{", name.replace('-', "_"));
            assert!(
                script.contains(&handler),
                "{components:?} {auth:?}: step {name} has no handler"
            );
        }
        assert!(steps.lines().any(|line| line.starts_with("android-boot ")));
        for (name, earlier) in steps_after(&steps) {
            assert!(
                STEPS_WITH_OUTPUT.contains(&earlier),
                "{components:?} {auth:?}: {name} brings back {earlier}, which leaves nothing for it"
            );
        }
        for line in steps.lines().filter(|line| line.contains(" mobile ")) {
            let name = line.split_whitespace().next().unwrap_or_default();
            assert!(
                name == "mobile-install" || runs_after(&steps, name, "mobile-install"),
                "{components:?} {auth:?}: {name} can run before mobile-install"
            );
        }
    }
    Ok(())
}

#[test]
fn the_full_stack_step_starts_after_the_packages_of_the_web_app() -> anyhow::Result<()> {
    for (component, after) in [(Component::Web, "web-install"), (Component::Backend, "-")] {
        let parent = tempfile::tempdir()?;
        let root = generate_new(&strict_options(parent.path(), &[component], None))?;
        let manifest = std::fs::read_to_string(root.join("baukit.toml"))?;
        std::fs::write(
            root.join("baukit.toml"),
            manifest.replace("full_stack_e2e = false", "full_stack_e2e = true"),
        )?;
        let listing = String::from_utf8(gate(&root, &["--list-steps"])?.stdout)?;
        let row = format!("full-stack-e2e stack {after} selected -");
        assert!(listing.lines().any(|line| line == row), "{listing}");
    }
    Ok(())
}

#[test]
fn a_products_own_mobile_install_runs_under_the_native_build_lock() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = generate_new(&strict_options(parent.path(), &[Component::Mobile], None))?;
    std::fs::write(
        root.join("scripts/quality-gate.local.sh"),
        "step_mobile_install() {\n  if flock -n mobile/.qa/native-build.lock true; then\n    \
         echo unlocked\n  else\n    echo locked\n  fi\n  count checked 1 install\n}\n",
    )?;
    let install = gate(&root, &["--step", "mobile-install"])?;
    assert_eq!(install.status.code(), Some(0), "{install:?}");
    let output = String::from_utf8(install.stdout)?;
    assert!(output.lines().any(|line| line == "locked"), "{output}");
    Ok(())
}

#[test]
fn local_steps_run_on_demand_and_unknown_steps_exit_with_usage_status() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = generate_new(&strict_options(parent.path(), &[Component::Mobile], None))?;
    std::fs::write(
        root.join("scripts/quality-gate.local.sh"),
        "step_extra_check() {\n  echo extra-check-ran\n  count checked 3 files\n}\n\
         step_silent() {\n  echo silent-ran\n}\n\
         step_nothing() {\n  count checked 0 files\n}\n",
    )?;
    let listing = String::from_utf8(gate(&root, &["--list-steps"])?.stdout)?;
    assert!(!listing.lines().any(|line| line.starts_with("extra-check ")));
    let local = gate(&root, &["--step", "extra-check"])?;
    assert_eq!(local.status.code(), Some(0), "{local:?}");
    let output = String::from_utf8(local.stdout)?;
    assert!(output.contains("extra-check-ran"));
    assert!(output.contains("gate: extra-check checked 3, skipped 0 (3 files)"));
    for (step, problem) in [
        ("silent", "gate: silent reported no count"),
        ("nothing", "gate: nothing checked 0 files"),
    ] {
        let failed = gate(&root, &["--step", step])?;
        assert_eq!(failed.status.code(), Some(1), "{failed:?}");
        assert!(String::from_utf8(failed.stderr)?.contains(problem));
    }
    let unknown = gate(&root, &["--step", "no-such-step"])?;
    assert_eq!(unknown.status.code(), Some(2));
    assert!(String::from_utf8(unknown.stderr)?.contains("gate: unknown step no-such-step"));
    Ok(())
}

#[test]
fn the_docs_rule_runs_only_when_the_manifest_enforces_it() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let mut options = strict_options(parent.path(), &[Component::Mobile], None);
    options.baukit_path = Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("../rust"));
    let root = generate_new(&options)?;
    std::fs::write(
        root.join("scripts/quality-gate.local.sh"),
        "run_baukit_cli() {\n  echo \"baukit $*\"\n}\n",
    )?;
    let manifest = std::fs::read_to_string(root.join("baukit.toml"))?;
    let switch = "docs_policy = \"enforce\"\n";
    anyhow::ensure!(manifest.contains(switch), "{manifest}");
    for (source, runs) in [
        (manifest.clone(), true),
        (manifest.replace(switch, "docs_policy = \"off\"\n"), false),
        (manifest.replace(switch, ""), false),
    ] {
        std::fs::write(root.join("baukit.toml"), source)?;
        let check = gate(&root, &["--step", "baukit-check"])?;
        assert!(check.status.success(), "{check:?}");
        let output = String::from_utf8(check.stdout)?;
        assert_eq!(output.contains(" docs --root ."), runs, "{output}");
    }
    Ok(())
}

#[test]
fn the_model_traces_step_costs_nothing_without_a_model_and_fails_on_an_unpaired_one()
-> anyhow::Result<()> {
    const STEP: [&str; 2] = ["--step", "model-traces"];
    let parent = tempfile::tempdir()?;
    let root = generate_new(&strict_options(parent.path(), &[Component::Mobile], None))?;
    let local = root.join("scripts/quality-gate.local.sh");
    std::fs::write(&local, "use_baukit_root() { exit 9; }\n")?;
    let empty = gate(&root, &STEP)?;
    assert_eq!(empty.status.code(), Some(0), "{empty:?}");
    assert!(
        String::from_utf8(empty.stdout)?.contains("no model under models/ has a trace spec"),
        "the step does not say why it checked nothing"
    );

    std::fs::write(
        &local,
        format!(
            "use_baukit_root() {{ :; }}\nrun_baukit_cli() {{ '{}' \"$@\"; }}\n",
            env!("CARGO_BIN_EXE_baukit")
        ),
    )?;
    let golden = root.join("models/Unknown/traces");
    std::fs::create_dir_all(&golden)?;
    let golden_only = gate(&root, &STEP)?;
    assert_eq!(golden_only.status.code(), Some(1), "{golden_only:?}");
    assert!(
        String::from_utf8(golden_only.stdout)?.contains("Unknown/traces: no UnknownTrace.tla"),
        "the step skipped the golden traces"
    );
    std::fs::remove_dir_all(root.join("models/Unknown"))?;

    let model = root.join("models/Lease");
    std::fs::create_dir_all(&model)?;
    std::fs::write(
        model.join("LeaseTrace.tla"),
        "---- MODULE LeaseTrace ----\n====\n",
    )?;
    std::fs::write(root.join("models/trace-check.sh"), "exit 0\n")?;
    let unpaired = gate(&root, &STEP)?;
    assert_eq!(unpaired.status.code(), Some(1), "{unpaired:?}");
    assert!(
        String::from_utf8(unpaired.stdout)?
            .contains("Lease: models/verify.toml declares no paired test")
    );
    Ok(())
}

#[test]
fn the_model_mutants_step_installs_the_packages_its_paired_tests_name() -> anyhow::Result<()> {
    let components = [Component::Backend, Component::Web, Component::Mobile];
    let parent = tempfile::tempdir()?;
    let root = generate_new(&strict_options(parent.path(), &components, None))?;
    std::fs::write(
        root.join("scripts/quality-gate.local.sh"),
        "use_baukit_root() { :; }\nstart_test_postgres() { :; }\n\
         step_web_install() { echo web >>calls; count checked 1 install; }\n\
         step_mobile_install() { echo mobile >>calls; count checked 1 install; }\n\
         run_baukit_cli() { echo \"$*\" >>calls; echo 'checked 1 mutant' >>\"$BAUKIT_GATE_COUNTS\"; }\n",
    )?;
    for (declaration, installs) in [
        ("command = [\"cargo\", \"test\"] # not mobile\n", ""),
        (
            "command = [\"corepack\", \"pnpm\", \"--dir\", \"mobile\", \"exec\", \"jest\"]\n",
            "mobile\n",
        ),
        (
            "command = [\"sh\", \"-c\", \"cd web && corepack pnpm test\"]\n",
            "web\n",
        ),
        (
            "command = [\"sh\", \"paired.sh\"]\nmutant = { file = \"mobile/src/sync.ts\" }\n",
            "mobile\n",
        ),
    ] {
        std::fs::write(root.join("calls"), "")?;
        std::fs::write(root.join("models/verify.toml"), declaration)?;
        let run = gate(&root, &["--step", "model-mutants"])?;
        assert!(run.status.success(), "{declaration}: {run:?}");
        assert_eq!(
            std::fs::read_to_string(root.join("calls"))?,
            format!("{installs}models verify --mutants\n"),
            "{declaration}"
        );
    }
    Ok(())
}

#[test]
fn the_model_steps_build_the_packages_a_product_names_for_them() -> anyhow::Result<()> {
    let flavors: [(&[Component], &str, &str); 3] = [
        (
            &[Component::Backend, Component::Web, Component::Mobile],
            "model-traces backend web-install,mobile-install,shared-build selected models",
            "web\nmobile\nbuild\n",
        ),
        (
            &[Component::Mobile],
            "model-traces mobile mobile-install,shared-build selected models",
            "mobile\nbuild\n",
        ),
        (
            &[Component::Backend],
            "model-traces backend shared-build selected models",
            "build\n",
        ),
    ];
    for (components, row, prepared) in flavors {
        let parent = tempfile::tempdir()?;
        let root = generate_new(&strict_options(parent.path(), components, None))?;
        std::fs::write(
            root.join("scripts/quality-gate.local.sh"),
            "model_traces_after=shared-build\n\
             use_baukit_root() { :; }\nstart_test_postgres() { :; }\n\
             step_web_install() { echo web >>calls; count checked 1 install; }\n\
             step_mobile_install() { echo mobile >>calls; count checked 1 install; }\n\
             step_shared_build() { echo build >>calls; count checked 1 build; }\n\
             run_baukit_cli() { echo \"$*\" >>calls; echo 'checked 1 mutant' >>\"$BAUKIT_GATE_COUNTS\"; }\n",
        )?;
        let listing = String::from_utf8(gate(&root, &["--list-steps"])?.stdout)?;
        assert!(listing.lines().any(|line| line == row), "{row}: {listing}");

        for (declaration, before) in [(None, ""), (Some("command = [\"true\"]\n"), prepared)] {
            std::fs::write(root.join("calls"), "")?;
            if let Some(declaration) = declaration {
                std::fs::write(root.join("models/verify.toml"), declaration)?;
            }
            let run = gate(&root, &["--step", "model-mutants"])?;
            assert!(run.status.success(), "{components:?}: {run:?}");
            let verified = declaration.map_or("", |_| "models verify --mutants\n");
            assert_eq!(
                std::fs::read_to_string(root.join("calls"))?,
                format!("{before}{verified}"),
                "{components:?}"
            );
        }
    }
    Ok(())
}

const FAKE_MUTANTS_DOCKER: &str = r#"#!/bin/sh
case $1 in
  run) echo run >> "$DOCKER_CALLS" ;;
  port) echo 127.0.0.1:54321 ;;
  rm) echo removed >> "$DOCKER_CALLS" ;;
esac
"#;
const FAKE_MUTANTS_CARGO: &str = r#"#!/bin/sh
[ "$*" != "mutants --version" ] || exit 0
echo "tests with $BAUKIT_TEST_POSTGRES_SERVER_URL" >> "$DOCKER_CALLS"
while [ "$1" != --output ]; do shift; done
mkdir -p "$2/mutants.out/log"
echo 'error: mismatched types' > "$2/mutants.out/log/a.log"
echo '{"outcomes": [{"scenario": {"Mutant": {"name": "a", "file": "a.rs"}}, "summary": "Unviable",
  "log_path": "log/a.log", "phase_results": [{"phase": "Build", "argv": ["true"],
  "process_status": {"Failure": 101}}]}]}' > "$2/mutants.out/outcomes.json"
"#;

#[test]
fn the_strict_mutation_run_shares_one_postgres_server_and_removes_it() -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let parent = tempfile::tempdir()?;
    let root = generate_new(&strict_options(parent.path(), &[Component::Backend], None))?;
    let initialized = Command::new("git")
        .args(["init", "--quiet"])
        .current_dir(&root)
        .status()?;
    anyhow::ensure!(initialized.success());
    let tools = parent.path().join("tools");
    std::fs::create_dir(&tools)?;
    for (name, body) in [
        ("docker", FAKE_MUTANTS_DOCKER),
        ("cargo-mutants", FAKE_MUTANTS_CARGO),
    ] {
        std::fs::write(tools.join(name), body)?;
        std::fs::set_permissions(tools.join(name), std::fs::Permissions::from_mode(0o755))?;
    }
    let calls = parent.path().join("calls");
    let run = product_shell(&root)
        .args(["scripts/quality-gate.sh", "--step", "mutants-full"])
        .env(
            "PATH",
            format!("{}:{}", tools.display(), std::env::var("PATH")?),
        )
        .env("CI", "true")
        .env("DOCKER_CALLS", &calls)
        .output()?;
    assert!(run.status.success(), "{run:?}");
    assert_eq!(
        std::fs::read_to_string(calls)?,
        "run\ntests with postgres://postgres:postgres@127.0.0.1:54321/postgres\nremoved\n"
    );
    Ok(())
}

const SIGNAL_AT: &str = r#"#!/bin/sh
echo command >> "$COMMANDS"
[ "$(wc -l < "$COMMANDS")" -ne "$STOP_AT" ] || kill -TERM "$PPID"
"#;

/// The shell traces each command it runs, and the trace prompt sends the signal, so each signal
/// arrives at a known command.
#[test]
fn a_signal_at_any_command_leaves_no_test_server() -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let parent = tempfile::tempdir()?;
    let root = generate_new(&strict_options(parent.path(), &[Component::Backend], None))?;
    let tools = parent.path().join("tools");
    std::fs::create_dir(&tools)?;
    for (name, body) in [("docker", FAKE_MUTANTS_DOCKER), ("signal_at", SIGNAL_AT)] {
        std::fs::write(tools.join(name), body)?;
        std::fs::set_permissions(tools.join(name), std::fs::Permissions::from_mode(0o755))?;
    }
    let path = format!("{}:{}", tools.display(), std::env::var("PATH")?);
    let docker_calls_with_a_signal_at = |stop_at: usize| -> anyhow::Result<(String, usize)> {
        let run = tempfile::tempdir()?;
        let (calls, commands) = (run.path().join("calls"), run.path().join("commands"));
        std::fs::write(&calls, "")?;
        product_shell(&root)
            .args(["-x", "scripts/quality-gate.sh", "--test-postgres"])
            .stdin(std::process::Stdio::null())
            .env("PATH", &path)
            .env("PS4", "$(signal_at)")
            .env("DOCKER_CALLS", &calls)
            .env("COMMANDS", &commands)
            .env("STOP_AT", stop_at.to_string())
            .output()?;
        let traced = std::fs::read_to_string(commands)?.lines().count();
        Ok((std::fs::read_to_string(calls)?, traced))
    };

    let (calls, commands) = docker_calls_with_a_signal_at(0)?;
    assert_eq!(calls, "run\nremoved\n");
    for stop_at in 1..=commands {
        let (calls, _) = docker_calls_with_a_signal_at(stop_at)?;
        assert!(
            calls.is_empty() || calls.ends_with("removed\n"),
            "SIGTERM at command {stop_at} of {commands}: {calls:?}"
        );
    }
    Ok(())
}
