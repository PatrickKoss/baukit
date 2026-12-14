#![cfg(unix)]
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use anyhow::{Context, Result, ensure};
use baukit_cli::{
    Component, Components, NewOptions, QualityProfile, doctor, generate_new, read_manifest,
};
use serde_yaml_ng::Value;

const STACK_CONFIG: &str = "e2e/playwright.stack.config.ts";
const ARTIFACTS_HOOK: &str = "./.github/actions/product-artifacts";
const SETUP_HOOK: &str = "./.github/actions/product-setup";
const JOBS_WITHOUT_PRODUCT_BUILDS: [&str; 5] = [
    "generated-scripts",
    "release-digests",
    "baukit-doctor",
    "observability-lint",
    "report-run",
];

fn render(
    parent: &Path,
    components: impl IntoIterator<Item = Component>,
    quality: QualityProfile,
) -> Result<PathBuf> {
    generate_new(&NewOptions {
        name: "extended".to_owned(),
        directory: parent.to_owned(),
        components: components.into_iter().collect::<Components>(),
        auth: None,
        force: false,
        into_existing: false,
        resolve_lockfiles: false,
        baukit_path: Some(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../rust")),
        port_offset: 0,
        quality,
        issued_on: None,
    })
}

fn replace_in_manifest(root: &Path, from: &str, to: &str) -> Result<()> {
    let path = root.join("baukit.toml");
    let manifest = fs::read_to_string(&path)?;
    ensure!(manifest.contains(from), "baukit.toml lacks `{from}`");
    Ok(fs::write(path, manifest.replacen(from, to, 1))?)
}

fn append_to_manifest(root: &Path, text: &str) -> Result<()> {
    let path = root.join("baukit.toml");
    let manifest = fs::read_to_string(&path)?;
    Ok(fs::write(path, format!("{manifest}\n{text}"))?)
}

fn fake_tools(directory: &Path, names: &[&str], body: &str) -> Result<String> {
    fs::create_dir(directory)?;
    for name in names {
        let tool = directory.join(name);
        fs::write(&tool, format!("#!/bin/sh\nset -eu\n{body}"))?;
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o755))?;
    }
    Ok(format!(
        "{}:{}",
        directory.display(),
        std::env::var("PATH")?
    ))
}

fn succeeded(output: Output) -> Result<String> {
    ensure!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?)
}

fn workflow_jobs(root: &Path, file: &str) -> Result<Vec<(String, Vec<Value>)>> {
    let text = fs::read_to_string(root.join(".github/workflows").join(file))?;
    let workflow: Value = serde_yaml_ng::from_str(&text)?;
    let jobs = workflow["jobs"].as_mapping().context("workflow has jobs")?;
    jobs.iter()
        .map(|(name, job)| {
            let name = name.as_str().context("job name")?.to_owned();
            let steps = job["steps"].as_sequence().context("job steps")?.clone();
            Ok((name, steps))
        })
        .collect()
}

fn uses(step: &Value) -> &str {
    step["uses"].as_str().unwrap_or_default()
}

#[test]
fn workflows_call_the_product_actions_only_when_their_files_exist() -> Result<()> {
    for (quality, files) in [
        (
            QualityProfile::Standard,
            &["ci.yml", "native.yml", "ui-explore.yml"][..],
        ),
        (
            QualityProfile::Strict,
            &["ci.yml", "native.yml", "nightly.yml", "ui-explore.yml"][..],
        ),
    ] {
        let parent = tempfile::tempdir()?;
        let components = [Component::Backend, Component::Web, Component::Mobile];
        let root = render(parent.path(), components, quality)?;
        for file in files {
            let mut hooked = 0;
            for (job, steps) in workflow_jobs(&root, file)? {
                let calls_artifacts = steps.iter().any(|step| uses(step) == ARTIFACTS_HOOK);
                assert_eq!(calls_artifacts, job == "strict-quality", "{file} {job}");
                if JOBS_WITHOUT_PRODUCT_BUILDS.contains(&job.as_str()) {
                    continue;
                }
                assert!(
                    uses(&steps[0]).starts_with("actions/checkout@"),
                    "{file} {job}"
                );
                assert_eq!(uses(&steps[1]), SETUP_HOOK, "{file} {job}");
                assert_eq!(
                    steps[1]["if"].as_str(),
                    Some("${{ hashFiles('.github/actions/product-setup/action.yml') != '' }}")
                );
                assert_eq!(
                    serde_yaml_ng::to_string(&steps[1]["with"])?,
                    "key: ${{ secrets.PRODUCT_SETUP_KEY }}\n"
                );
                hooked += 1;
                if calls_artifacts {
                    let last = steps.last().context("strict job has steps")?;
                    assert_eq!(uses(last), ARTIFACTS_HOOK);
                    assert_eq!(
                        last["if"].as_str(),
                        Some(
                            "${{ always() && hashFiles('.github/actions/product-artifacts/action.yml') != '' }}"
                        )
                    );
                }
            }
            assert!(hooked > 0, "{quality:?} {file}");
            let workflow = fs::read_to_string(root.join(".github/workflows").join(file))?;
            assert!(!workflow.contains("toJSON(secrets"), "{file}");
        }
        assert!(!root.join(".github/actions").exists());
    }
    Ok(())
}

#[test]
fn openapi_scripts_run_from_any_directory_with_the_declared_paths_and_pnpm() -> Result<()> {
    let web_pin = include_str!("../../templates/web/web/package.json")
        .lines()
        .find_map(|line| line.trim().strip_prefix("\"packageManager\": \""))
        .and_then(|value| value.split(['+', '"']).next())
        .context("the web template pins pnpm")?;
    let rust_pin = include_str!("../../templates/common/mise.toml")
        .lines()
        .find_map(|line| line.strip_prefix("rust = { version = \""))
        .and_then(|value| value.split('"').next())
        .context("the template pins Rust")?;
    for (components, pin, package) in [
        (vec![Component::Backend], web_pin, None),
        (
            vec![Component::Backend, Component::Web],
            "pnpm@1.2.3",
            Some("web/package.json"),
        ),
        (
            vec![Component::Backend, Component::Mobile],
            "pnpm@1.2.3",
            Some("mobile/package.json"),
        ),
    ] {
        let parent = tempfile::tempdir()?;
        let root = render(parent.path(), components, QualityProfile::Standard)?;
        if let Some(package) = package {
            let path = root.join(package);
            let pinned = fs::read_to_string(&path)?.replace(web_pin, "pnpm@1.2.3+sha512.abc");
            fs::write(path, pinned)?;
        }
        replace_in_manifest(
            &root,
            "schema = \"backend/openapi.json\"",
            "schema = \"contracts/service.json\"",
        )?;
        let log = parent.path().join("calls.log");
        let path = fake_tools(
            &parent.path().join("bin"),
            &["cargo", "corepack", "rustc"],
            &format!(
                "if [ \"$(basename \"$0\")\" = rustc ]; then echo \"rustc {rust_pin} (fake)\"; exit; fi\n\
                 echo \"$(basename \"$0\") $(pwd -P) $*\" >> \"$CALLS\"\n\
                 if [ \"$(basename \"$0\")\" = corepack ]; then touch generated/openapi.d.ts; fi\n"
            ),
        )?;
        for script in ["openapi.sh", "openapi-client.sh"] {
            succeeded(
                Command::new("sh")
                    .arg(root.join("scripts").join(script))
                    .current_dir("/")
                    .env("PATH", &path)
                    .env("CALLS", &log)
                    .output()?,
            )?;
        }
        let calls = fs::read_to_string(&log)?;
        let home = root.canonicalize()?.display().to_string();
        assert_eq!(
            calls,
            format!(
                "cargo {home} run --manifest-path backend/Cargo.toml -p extended-bin --bin openapi -- contracts/service.json\n\
                 corepack {home} {pin} dlx openapi-typescript@7.13.0 contracts/service.json -o generated/openapi.d.ts\n"
            )
        );
    }
    Ok(())
}

fn run_setup(root: &Path, prefix: Option<&str>) -> Result<String> {
    let mut command = Command::new("sh");
    command
        .arg(root.join("scripts/setup.sh"))
        .current_dir("/")
        .env_remove("CARGO_TARGET_CACHE_PREFIX");
    if let Some(prefix) = prefix {
        command.env("CARGO_TARGET_CACHE_PREFIX", prefix);
    }
    succeeded(command.output()?)?;
    let env = root.join(".env");
    Ok(if env.exists() {
        fs::read_to_string(env)?
    } else {
        String::new()
    })
}

#[test]
fn setup_writes_the_cache_prefix_from_the_manifest_or_the_environment() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let root = render(
        parent.path(),
        [Component::Backend],
        QualityProfile::Standard,
    )?;
    assert_eq!(run_setup(&root, None)?, "");

    append_to_manifest(
        &root,
        "[backend.image]\ntarget_cache_prefix = \"extended\"\n",
    )?;
    let path = fake_tools(
        &parent.path().join("bin"),
        &["docker"],
        "echo \"CARGO_TARGET_CACHE_PREFIX=$CARGO_TARGET_CACHE_PREFIX\"\n",
    )?;
    let docker = succeeded(
        Command::new("sh")
            .arg(root.join("scripts/docker.sh"))
            .args(["compose", "build"])
            .env("PATH", path)
            .env_remove("CARGO_TARGET_CACHE_PREFIX")
            .output()?,
    )?;
    assert_eq!(run_setup(&root, None)?, docker);
    assert_eq!(run_setup(&root, Some("later"))?, docker);

    fs::write(root.join(".env"), "CARGO_TARGET_CACHE_PREFIX=\n")?;
    assert_eq!(
        run_setup(&root, Some("shared-ci"))?,
        "CARGO_TARGET_CACHE_PREFIX=shared-ci\n"
    );
    Ok(())
}

#[test]
fn webkit_repeats_run_the_configured_suite_outside_the_loopback_namespace() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let root = render(parent.path(), [Component::Web], QualityProfile::Strict)?;
    replace_in_manifest(
        &root,
        "critical_paths = []",
        "critical_paths = [\"e2e/tests/qa-axe.spec.ts\"]",
    )?;
    let path = fake_tools(
        &parent.path().join("bin"),
        &["corepack"],
        "echo \"corepack $*\"\n\
         echo '{\"stats\": {\"expected\": 6, \"unexpected\": 0, \"flaky\": 0, \"skipped\": 0}}' \
         > \"$PLAYWRIGHT_JSON_OUTPUT_FILE\"\n",
    )?;
    fs::write(
        root.join("scripts/with-loopback-network.sh"),
        "echo loopback\nexec \"$@\"\n",
    )?;
    let repeats = || -> Result<String> {
        succeeded(
            Command::new("sh")
                .args(["scripts/quality-gate.sh", "--step", "webkit-repeats"])
                .current_dir(&root)
                .env("PATH", &path)
                .env_remove("BAUKIT_E2E_NETWORK_ISOLATION")
                .output()?,
        )
    };
    let suite = "exec playwright test e2e/tests/qa-axe.spec.ts --project=webkit-desktop \
                 --project=mobile-safari --repeat-each 3 --reporter=line,html,json --config";
    let hermetic = repeats()?;
    assert!(hermetic.starts_with("loopback\n"), "{hermetic}");
    assert!(
        hermetic.contains(&format!("{suite} e2e/playwright.config.ts\n")),
        "{hermetic}"
    );

    replace_in_manifest(
        &root,
        "webkit_repeats = 3",
        &format!("webkit_repeats = 3\nwebkit_config = \"{STACK_CONFIG}\""),
    )?;
    let stack = repeats()?;
    assert!(!stack.contains("loopback"), "{stack}");
    assert!(
        stack.contains(&format!("{suite} {STACK_CONFIG}\n")),
        "{stack}"
    );
    Ok(())
}

#[test]
fn doctor_checks_the_extension_keys() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let root = render(
        parent.path(),
        [Component::Backend, Component::Web],
        QualityProfile::Standard,
    )?;
    let manifest = read_manifest(&root)?;
    let doctor_with = |config: &str, prefix: &str| {
        let mut manifest = manifest.clone();
        manifest.quality.webkit_config = Some(config.to_owned());
        manifest.quality.shell_lint_exclude = vec!["backend/**/tests/fixtures/**".to_owned()];
        manifest.backend.image.target_cache_prefix = Some(prefix.to_owned());
        fs::write(root.join("baukit.toml"), toml::to_string(&manifest)?)?;
        doctor(&root)
    };
    for (config, prefix, finding) in [
        (
            STACK_CONFIG,
            "extended",
            "quality.webkit_config `web/e2e/playwright.stack.config.ts` does not exist",
        ),
        (
            "e2e/../vite.config.ts",
            "extended",
            "quality.webkit_config `e2e/../vite.config.ts` must be an e2e/*.config.ts file",
        ),
        (
            "e2e/playwright.config.ts",
            "bad prefix",
            "backend.image.target_cache_prefix",
        ),
    ] {
        let error = doctor_with(config, prefix).expect_err(finding);
        assert!(format!("{error:#}").contains(finding), "{error:#}");
    }
    fs::write(root.join("web").join(STACK_CONFIG), "export default {};\n")?;
    doctor_with(STACK_CONFIG, "extended")?;
    Ok(())
}
