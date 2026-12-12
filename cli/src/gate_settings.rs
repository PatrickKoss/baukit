use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    process::Command,
};

use serde::{Deserialize, Serialize};

use crate::{AuthProvider, Capabilities, QualityManifest};

const FIRST_EMULATOR_PORT: u16 = 5556;
const EMULATOR_BLOCK_PORTS: u16 = 8;
const PRODUCT_EMULATOR_BLOCKS: u32 = 16;
const LAST_EMULATOR_PORT: u16 = 5810;
const DEFAULT_ANDROID_EMULATORS: u8 = 2;
const MAX_ANDROID_EMULATORS: u8 = 4;

pub const fn default_android_emulators() -> u8 {
    DEFAULT_ANDROID_EMULATORS
}
const DEPLOY_VALUES_STEP: &str = "deploy-values";
const STRICT_GATE_TEMPLATE: &str = "templates/common/__strict__/scripts/quality-gate.sh";
const DEPLOY_VALUES_PROBE: &str = "deploy/gitops/base/helmrelease.yaml";
const FNV_OFFSET: u32 = 0x811c_9dc5;
const FNV_PRIME: u32 = 0x0100_0193;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct GateBudgetMinutes {
    #[serde(default = "default_full_budget")]
    pub full: u16,
    #[serde(default = "default_affected_budget")]
    pub affected: u16,
}

impl Default for GateBudgetMinutes {
    fn default() -> Self {
        Self {
            full: default_full_budget(),
            affected: default_affected_budget(),
        }
    }
}

const fn default_full_budget() -> u16 {
    10
}

const fn default_affected_budget() -> u16 {
    5
}

pub const DEFAULT_CI_TIMEOUT_MINUTES: u16 = 90;
const MAX_CI_TIMEOUT_MINUTES: u16 = 360;

/// Settings the generated `ci.yml` quality job takes from `[quality.ci]`.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CiSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_minutes: Option<u16>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
}

fn valid_env_name(name: &str) -> bool {
    let mut characters = name.chars();
    characters
        .next()
        .is_some_and(|first| first.is_ascii_uppercase() || first == '_')
        && characters.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

fn validate_ci(ci: &CiSettings, failures: &mut Vec<String>) {
    if let Some(minutes) = ci.timeout_minutes
        && !(1..=MAX_CI_TIMEOUT_MINUTES).contains(&minutes)
    {
        failures.push(format!(
            "quality.ci.timeout_minutes must be from 1 to {MAX_CI_TIMEOUT_MINUTES}"
        ));
    }
    for name in ci.env.keys().filter(|name| !valid_env_name(name)) {
        failures.push(format!(
            "quality.ci.env key `{name}` must be upper case letters, digits and underscores"
        ));
    }
}

/// First console port of one of the 16 product blocks from 5556 to 5683, picked by name.
/// A block holds 8 ports: the console and ADB ports of up to 4 emulators.
pub fn default_emulator_port(product: &str) -> u16 {
    let hash = product.bytes().fold(FNV_OFFSET, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(FNV_PRIME)
    });
    let block = u16::try_from(hash % PRODUCT_EMULATOR_BLOCKS).unwrap_or_default();
    FIRST_EMULATOR_PORT + EMULATOR_BLOCK_PORTS * block
}

/// Console and ADB ports the emulators take, and the block that must hold them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EmulatorPorts {
    pub first: u32,
    pub last: u32,
    pub block_first: u32,
    pub block_last: u32,
}

pub fn emulator_ports(port: u16, emulators: u8) -> EmulatorPorts {
    let first = u32::from(port);
    let block = u32::from(EMULATOR_BLOCK_PORTS);
    let block_first = u32::from(FIRST_EMULATOR_PORT)
        + (first.saturating_sub(u32::from(FIRST_EMULATOR_PORT)) / block) * block;
    EmulatorPorts {
        first,
        last: first + 2 * u32::from(emulators.max(1)) - 1,
        block_first,
        block_last: block_first + block - 1,
    }
}

/// Doctor's line for the emulator ports a mobile product's settings take.
pub fn emulator_summary(quality: &QualityManifest, capabilities: &Capabilities) -> Option<String> {
    let port = quality
        .android_emulator_port
        .filter(|_| capabilities.components.mobile())?;
    let emulators = quality
        .android_emulators
        .unwrap_or(DEFAULT_ANDROID_EMULATORS);
    let ports = emulator_ports(port, emulators);
    Some(format!(
        "quality.android_emulator_port {port} with {emulators} emulators takes ports {} to {} in block {} to {}",
        ports.first, ports.last, ports.block_first, ports.block_last
    ))
}

pub fn default_affected(capabilities: &Capabilities) -> BTreeMap<String, Vec<String>> {
    let mut affected = BTreeMap::new();
    let mut add = |glob: &str, tokens: &[&str]| {
        affected.insert(
            glob.to_owned(),
            tokens.iter().map(|token| (*token).to_owned()).collect(),
        );
    };
    for document in [
        "README.md",
        "CLAUDE.md",
        "AGENTS.md",
        "CHANGELOG.md",
        "docs/**",
    ] {
        add(document, &[]);
    }
    if capabilities.components.backend() {
        // backend/fuzz path-depends on the crates, and the image builds them from source.
        add("backend/crates/**", &["backend", "fuzz", "images"]);
        add("backend/Cargo.toml", &["backend", "fuzz", "images"]);
        add("backend/Dockerfile", &["images"]);
        add("deploy/**", &[DEPLOY_VALUES_STEP]);
    }
    if capabilities.components.web() {
        add("web/src/**", &["web"]);
        add("web/public/**", &["web"]);
        add("web/index.html", &["web"]);
        add("web/e2e/**", &["web-e2e"]);
    }
    if capabilities.components.mobile() {
        add("mobile/**", &["mobile"]);
        add(
            "mobile/.maestro/**",
            &["mobile", "android-build", "android-e2e"],
        );
    }
    affected
}

pub fn render_quality_extras(name: &str, capabilities: &Capabilities, strict: bool) -> String {
    let mut text = String::new();
    if capabilities.components.mobile() {
        text.push_str(&format!(
            "android_emulator_port = {}\nandroid_emulators = {}\n",
            default_emulator_port(name),
            default_android_emulators()
        ));
    }
    if !strict {
        return text;
    }
    text.push_str("shared = []\n");
    let budget = GateBudgetMinutes::default();
    text.push_str(&format!(
        "\n[quality.gate_budget_minutes]\nfull = {}\naffected = {}\n\n{}\n[quality.affected]\n",
        budget.full,
        budget.affected,
        mutants_budget::render_mutants_budget(capabilities) + &cache::render_cache(capabilities)
    ));
    for (glob, tokens) in default_affected(capabilities) {
        let list = tokens
            .iter()
            .map(|token| format!("\"{token}\""))
            .collect::<Vec<_>>()
            .join(", ");
        text.push_str(&format!("\"{glob}\" = [{list}]\n"));
    }
    text
}

/// Lanes, steps and selection tokens a product's gate defines.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GateSteps {
    pub lanes: BTreeSet<String>,
    pub steps: BTreeSet<String>,
    pub tokens: BTreeSet<String>,
}

const GATE_SCRIPT: &str = "scripts/quality-gate.sh";
const STEP_FIELDS: usize = 5;

/// Parses `name lane after mode tokens` lines from `quality-gate.sh --list-steps`.
pub fn parse_gate_steps(listing: &str) -> Result<GateSteps, String> {
    let mut gate = GateSteps::default();
    for line in listing.lines().filter(|line| !line.trim().is_empty()) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let [name, lane, _, _, tokens] = fields[..] else {
            return Err(format!(
                "{GATE_SCRIPT} --list-steps printed `{line}`, expected {STEP_FIELDS} fields"
            ));
        };
        gate.steps.insert(name.to_owned());
        gate.lanes.insert(lane.to_owned());
        gate.tokens.extend([name.to_owned(), lane.to_owned()]);
        if tokens != "-" {
            gate.tokens.extend(
                tokens
                    .split(',')
                    .filter(|token| !token.is_empty())
                    .map(str::to_owned),
            );
        }
    }
    Ok(gate)
}

/// Lists the product gate's steps, or `None` when the product has no strict gate script.
pub fn list_gate_steps(root: &Path) -> Option<Result<GateSteps, String>> {
    if !root.join(GATE_SCRIPT).is_file() {
        return None;
    }
    let output = match Command::new("sh")
        .args([GATE_SCRIPT, "--list-steps"])
        .current_dir(root)
        .output()
    {
        Ok(output) => output,
        Err(error) => {
            return Some(Err(format!(
                "could not run {GATE_SCRIPT} --list-steps: {error}"
            )));
        }
    };
    if !output.status.success() {
        return Some(Err(format!(
            "{GATE_SCRIPT} --list-steps failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Some(parse_gate_steps(&String::from_utf8_lossy(&output.stdout)))
}

const STEP_TABLE_START: &str = "cat <<'STEPS'\n";
const STEP_TABLE_END: &str = "STEPS\n";

/// Renders the template gate's step table for `capabilities` and returns its step names.
pub fn template_steps(
    gate_template: &str,
    capabilities: &Capabilities,
) -> Result<BTreeSet<String>, String> {
    let table = gate_template
        .split_once(STEP_TABLE_START)
        .and_then(|(_, tail)| tail.split_once(STEP_TABLE_END))
        .map(|(table, _)| table)
        .ok_or("the template gate has no step table")?;
    let context = minijinja::context! { context => minijinja::context! {
        backend => capabilities.components.backend(),
        mcp => capabilities.components.mcp(),
        mobile => capabilities.components.mobile(),
        web => capabilities.components.web(),
        auth_enabled => capabilities.auth.is_some(),
        auth_oidc => capabilities.auth == Some(AuthProvider::Oidc),
    }};
    let rendered = minijinja::Environment::new()
        .render_str(table, context)
        .map_err(|error| format!("could not render the template step table: {error}"))?;
    Ok(parse_gate_steps(&rendered)?.steps)
}

/// Reports template steps that the product's gate does not list.
pub fn validate_template_steps(
    template: &BTreeSet<String>,
    gate: &GateSteps,
    failures: &mut Vec<String>,
) {
    let missing: Vec<&str> = template
        .difference(&gate.steps)
        .map(String::as_str)
        .collect();
    if !missing.is_empty() {
        failures.push(format!(
            "{GATE_SCRIPT} --list-steps lacks template steps for the declared capabilities: {}",
            missing.join(", ")
        ));
    }
}

const MOBILE_TOKENS: [&str; 12] = [
    "mobile",
    "mobile-install",
    "mobile-typecheck",
    "mobile-lint",
    "maestro-lint",
    "native-lint",
    "expo-doctor",
    "mobile-unit",
    "ios-check",
    "android-build",
    "android-boot",
    "android-e2e",
];

fn known_tokens(capabilities: &Capabilities, quality: &QualityManifest) -> Vec<&'static str> {
    let mut tokens = vec![
        "fast",
        "scripts-tests",
        "markdown-links",
        "preflight",
        "baukit-doctor",
        "baukit-check",
        "workflow-lint",
        "secret-scan",
        "osv",
        "python-lint",
        "shell-lint",
        "metric-names",
    ];
    if capabilities.components.backend() {
        tokens.extend([
            "openapi",
            "rust-fmt",
            "migrations",
            "backend",
            "rust-clippy",
            "rust-msrv",
            "rust-tests",
            "rust-doctests",
            "cargo-deny",
            DEPLOY_VALUES_STEP,
            "fuzz",
            "images",
            "kani",
        ]);
    }
    if capabilities.components.web() {
        tokens.extend([
            "spec-purposes",
            "web",
            "web-e2e",
            "playwright",
            "web-install",
            "web-build",
            "web-lint",
            "web-unit",
            "web-service-worker",
            "webkit-repeats",
        ]);
    }
    if capabilities.components.mobile() {
        tokens.extend(MOBILE_TOKENS);
        if !capabilities.components.web() {
            tokens.push("mobile-service-worker");
        }
    }
    if capabilities.components.web() || capabilities.components.mobile() {
        tokens.extend(["ts-format", "ts-unused", "ts-duplicates", "lint-audit"]);
    }
    if matches!(
        capabilities.auth,
        Some(AuthProvider::Clerk | AuthProvider::Workos)
    ) {
        if capabilities.components.web() {
            tokens.push("web-bundle");
        }
        if capabilities.components.mobile() {
            tokens.push("mobile-bundle");
        }
    }
    if quality.full_stack_e2e {
        tokens.extend(["stack", "full-stack-e2e"]);
    }
    tokens
}

fn glob_matches(glob: &str, path: &str) -> bool {
    globset::GlobBuilder::new(glob)
        .literal_separator(true)
        .build()
        .is_ok_and(|glob| glob.compile_matcher().is_match(path))
}

fn invalid_glob(glob: &str) -> bool {
    glob.is_empty()
        || Path::new(glob).is_absolute()
        || glob.split('/').any(|part| part == ".." || part.is_empty())
}

fn validate_android(
    quality: &QualityManifest,
    capabilities: &Capabilities,
    failures: &mut Vec<String>,
) {
    if let Some(port) = quality.android_emulator_port {
        if !capabilities.components.mobile() {
            failures
                .push("quality.android_emulator_port requires the mobile capability".to_owned());
        } else if !(FIRST_EMULATOR_PORT..=LAST_EMULATOR_PORT).contains(&port) || port % 2 != 0 {
            failures.push(format!(
                "quality.android_emulator_port must be an even port from {FIRST_EMULATOR_PORT} to {LAST_EMULATOR_PORT}"
            ));
        }
    }
    if quality.android_wifi && !capabilities.components.mobile() {
        failures.push("quality.android_wifi requires the mobile capability".to_owned());
    }
    let count = quality
        .android_emulators
        .unwrap_or(DEFAULT_ANDROID_EMULATORS);
    if quality.android_emulators.is_some() && !capabilities.components.mobile() {
        failures.push("quality.android_emulators requires the mobile capability".to_owned());
    } else if !(1..=MAX_ANDROID_EMULATORS).contains(&count) {
        failures.push(format!(
            "quality.android_emulators must be from 1 to {MAX_ANDROID_EMULATORS}"
        ));
    } else if capabilities.components.mobile() {
        let ports = emulator_ports(
            quality.android_emulator_port.unwrap_or(FIRST_EMULATOR_PORT),
            count,
        );
        if ports.last > ports.block_last {
            failures.push(format!(
                "quality.android_emulator_port {} with {count} emulators takes ports {} to {}, past its block {} to {}; start the range at {}",
                ports.first, ports.first, ports.last, ports.block_first, ports.block_last, ports.block_first
            ));
        }
    }
}

fn valid_resource_name(name: &str) -> bool {
    let mut characters = name.chars();
    characters
        .next()
        .is_some_and(|first| first.is_ascii_lowercase())
        && characters.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn validate_resources(
    table: &str,
    resources: &BTreeMap<String, Vec<String>>,
    lanes_and_steps: &BTreeSet<String>,
    failures: &mut Vec<String>,
) {
    for (name, members) in resources {
        if !valid_resource_name(name) {
            failures.push(format!(
                "quality.{table} `{name}` must start with a lowercase letter and hold only lowercase letters, digits and `-`"
            ));
        }
        for member in members {
            if !lanes_and_steps.contains(member) {
                failures.push(format!(
                    "quality.{table} `{name}` names unknown lane or step `{member}`"
                ));
            }
        }
    }
}

pub fn validate(
    quality: &QualityManifest,
    capabilities: &Capabilities,
    gate: Option<&GateSteps>,
    failures: &mut Vec<String>,
) {
    validate_android(quality, capabilities, failures);
    validate_ci(&quality.ci, failures);
    let budget = &quality.gate_budget_minutes;
    if budget.full == 0 || budget.affected == 0 {
        failures.push("quality.gate_budget_minutes values must be greater than zero".to_owned());
    }
    let known: BTreeSet<String> = gate.map_or_else(
        || {
            known_tokens(capabilities, quality)
                .into_iter()
                .map(str::to_owned)
                .collect()
        },
        |gate| gate.tokens.clone(),
    );
    for (glob, tokens) in &quality.affected {
        if invalid_glob(glob) {
            failures.push(format!(
                "quality.affected glob `{glob}` must be a relative path without `..`"
            ));
        }
        for token in tokens {
            let valid = match token.split_once(':') {
                Some(("playwright", tag)) => {
                    known.contains("playwright") && tag.starts_with('@') && tag.len() > 1
                }
                Some(_) => false,
                None => known.contains(token),
            };
            if !valid {
                failures.push(format!(
                    "quality.affected `{glob}` names unknown lane or step `{token}`"
                ));
            }
        }
    }
    let lanes_and_steps: BTreeSet<String> = gate.map_or_else(
        || known.clone(),
        |gate| gate.lanes.union(&gate.steps).cloned().collect(),
    );
    for name in &quality.light {
        if !lanes_and_steps.contains(name) {
            failures.push(format!("quality.light names unknown lane or step `{name}`"));
        }
    }
    cache::validate_cache(
        &quality.cache,
        gate.map_or(&known, |gate| &gate.steps),
        failures,
    );
    admission::validate_admission(&quality.admission, failures);
    tiers::validate_tiers(quality, gate.map_or(&known, |gate| &gate.steps), failures);
    step_costs::validate_step_costs(quality, gate.map_or(&known, |gate| &gate.steps), failures);
    deploy_values::validate_deploy_glob(quality, capabilities, gate, failures);
    validate_resources("resources", &quality.resources, &lanes_and_steps, failures);
    validate_resources(
        "shared_resources",
        &quality.shared_resources,
        &lanes_and_steps,
        failures,
    );
    validate_resources(
        "creator_resources",
        &quality.creator_resources,
        &lanes_and_steps,
        failures,
    );
    for (key, globs) in [
        ("shared", &quality.shared),
        ("docs_only", &quality.docs_only),
        ("shell_lint_exclude", &quality.shell_lint_exclude),
    ] {
        for glob in globs.iter().filter(|glob| invalid_glob(glob)) {
            failures.push(format!(
                "quality.{key} glob `{glob}` must be a relative path without `..`"
            ));
        }
    }
}

mod admission;
mod cache;
mod deploy_values;
mod mutants_budget;
mod step_costs;
pub mod tiers;
pub mod webkit;

pub use admission::AdmissionSettings;
pub use cache::CacheSettings;
pub use step_costs::StepCost;

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn capabilities(backend: bool, web: bool, mobile: bool) -> Capabilities {
        toml::from_str(&format!(
            "analytics = \"posthog\"\nbackend = {backend}\nworker = false\nmobile = {mobile}\nweb = {web}\npwa = false\n"
        ))
        .expect("capabilities parse")
    }

    #[test]
    fn default_emulator_ports_start_a_product_block() {
        let ports: Vec<u16> = [
            "bauvisite",
            "eigenruhe",
            "hebkit",
            "kassensturz",
            "leitbild",
            "lesezeichen",
            "redemut",
            "laufbefund",
            "schlauzug",
            "schluesselbund",
            "heldengang",
            "tiefgang",
        ]
        .iter()
        .map(|name| default_emulator_port(name))
        .collect();
        let blocks: Vec<u16> = ports
            .iter()
            .map(|port| (port - FIRST_EMULATOR_PORT) / EMULATOR_BLOCK_PORTS)
            .collect();
        for (port, block) in ports.iter().zip(&blocks) {
            assert_eq!(
                (port - FIRST_EMULATOR_PORT) % EMULATOR_BLOCK_PORTS,
                0,
                "{port}"
            );
            assert!(u32::from(*block) < PRODUCT_EMULATOR_BLOCKS, "{port}");
            let range = emulator_ports(*port, MAX_ANDROID_EMULATORS);
            assert_eq!(
                (range.first, range.last),
                (range.block_first, range.block_last)
            );
        }
        let mut unique = blocks;
        unique.sort_unstable();
        unique.dedup();
        assert!(unique.len() > 1);
        assert_eq!(
            default_emulator_port("schlauzug"),
            default_emulator_port("schlauzug")
        );
    }

    #[test]
    fn emulator_ranges_must_stay_in_their_block() {
        let caps = capabilities(false, false, true);
        for (text, expected) in [
            ("android_emulator_port = 5644\n", None),
            (
                "android_emulator_port = 5646\nandroid_emulators = 3\n",
                None,
            ),
            ("android_emulator_port = 5790\n", None),
            (
                "android_emulator_port = 5594\n",
                Some(
                    "quality.android_emulator_port 5594 with 2 emulators takes ports 5594 to 5597, past its block 5588 to 5595; start the range at 5588",
                ),
            ),
            (
                "android_emulator_port = 5644\nandroid_emulators = 4\n",
                None,
            ),
            (
                "android_emulator_port = 5646\nandroid_emulators = 4\n",
                Some(
                    "quality.android_emulator_port 5646 with 4 emulators takes ports 5646 to 5653, past its block 5644 to 5651; start the range at 5644",
                ),
            ),
        ] {
            let quality: QualityManifest = toml::from_str(text).expect("parses");
            let mut failures = Vec::new();
            validate(&quality, &caps, None, &mut failures);
            assert_eq!(failures, expected.into_iter().collect::<Vec<_>>(), "{text}");
        }
        let quality: QualityManifest =
            toml::from_str("android_emulator_port = 5790\n").expect("parses");
        assert_eq!(
            emulator_summary(&quality, &caps).as_deref(),
            Some(
                "quality.android_emulator_port 5790 with 2 emulators takes ports 5790 to 5793 in block 5788 to 5795"
            )
        );
        assert_eq!(
            emulator_summary(&quality, &capabilities(true, false, false)),
            None
        );
    }

    #[test]
    fn default_table_follows_capabilities() {
        let backend_only = default_affected(&capabilities(true, false, false));
        assert_eq!(
            backend_only["backend/crates/**"],
            ["backend", "fuzz", "images"]
        );
        assert_eq!(backend_only["deploy/**"], ["deploy-values"]);
        assert!(!backend_only.contains_key("web/src/**"));
        assert!(!default_affected(&capabilities(false, true, false)).contains_key("deploy/**"));
        let all = default_affected(&capabilities(true, true, true));
        assert_eq!(all["mobile/**"], ["mobile"]);
        assert_eq!(
            all["mobile/.maestro/**"],
            ["mobile", "android-build", "android-e2e"]
        );
        assert_eq!(all["web/e2e/**"], ["web-e2e"]);
        assert!(all["docs/**"].is_empty());
    }

    #[test]
    fn rendered_defaults_validate() {
        let caps = capabilities(true, true, true);
        #[derive(Deserialize)]
        struct Rendered {
            quality: QualityManifest,
        }
        let text = format!(
            "[quality]\nprofile = \"strict\"\n{}",
            render_quality_extras("demo", &caps, true)
        );
        let Rendered { quality } = toml::from_str(&text).expect("quality parses");
        assert_eq!(quality.gate_budget_minutes, GateBudgetMinutes::default());
        assert_eq!(
            quality.android_emulator_port,
            Some(default_emulator_port("demo"))
        );
        assert_eq!(quality.android_emulators, Some(2));
        assert_eq!(quality.gate_budget_minutes.full, 10);
        assert_eq!(quality.gate_budget_minutes.affected, 5);
        assert_eq!(
            quality.cache.never,
            [
                "secret-scan",
                "osv",
                "cargo-deny",
                "migrations",
                "ts-duplicates"
            ]
        );
        let mut failures = Vec::new();
        validate(&quality, &caps, None, &mut failures);
        assert!(failures.is_empty(), "{failures:?}");
    }

    #[test]
    fn invalid_settings_are_reported() {
        let caps = capabilities(true, false, false);
        let quality: QualityManifest = toml::from_str(
            "android_emulator_port = 5557\nshared = [\"../x\"]\ndocs_only = [\"/abs.md\"]\n[gate_budget_minutes]\nfull = 0\n[affected]\n\"/abs\" = [\"backend\"]\n\"web/**\" = [\"web\", \"playwright:@x\", \"nope\"]\n",
        )
        .expect("quality parses");
        let mut failures = Vec::new();
        validate(&quality, &caps, None, &mut failures);
        let text = failures.join("\n");
        assert!(text.contains("android_emulator_port requires the mobile capability"));
        assert!(text.contains("gate_budget_minutes values must be greater than zero"));
        assert!(text.contains("glob `/abs` must be a relative path"));
        assert!(text.contains("unknown lane or step `web`"));
        assert!(text.contains("unknown lane or step `playwright:@x`"));
        assert!(text.contains("unknown lane or step `nope`"));
        assert!(text.contains("quality.shared glob `../x`"));
        assert!(text.contains("quality.docs_only glob `/abs.md`"));
    }

    #[test]
    fn emulator_counts_must_fit_the_port_range() {
        let caps = capabilities(false, false, true);
        for (text, failures_expected) in [
            ("android_emulators = 2\n", 0),
            ("android_emulators = 0\n", 1),
            ("android_emulators = 5\n", 1),
            ("android_emulator_port = 5810\nandroid_emulators = 2\n", 1),
            ("android_emulator_port = 5804\nandroid_emulators = 4\n", 0),
        ] {
            let quality: QualityManifest = toml::from_str(text).expect("parses");
            let mut failures = Vec::new();
            validate(&quality, &caps, None, &mut failures);
            assert_eq!(failures.len(), failures_expected, "{text}: {failures:?}");
        }
        let quality: QualityManifest = toml::from_str("android_emulators = 2\n").expect("parses");
        let mut failures = Vec::new();
        validate(
            &quality,
            &capabilities(true, false, false),
            None,
            &mut failures,
        );
        assert_eq!(
            failures,
            ["quality.android_emulators requires the mobile capability"]
        );
    }

    #[test]
    fn android_wifi_requires_the_mobile_capability() {
        let quality: QualityManifest = toml::from_str("android_wifi = true\n").expect("parses");
        let mut failures = Vec::new();
        validate(
            &quality,
            &capabilities(false, false, true),
            None,
            &mut failures,
        );
        assert!(failures.is_empty(), "{failures:?}");
        validate(
            &quality,
            &capabilities(true, false, false),
            None,
            &mut failures,
        );
        assert_eq!(
            failures,
            ["quality.android_wifi requires the mobile capability"]
        );
    }

    #[test]
    fn odd_or_out_of_range_ports_fail() {
        let caps = capabilities(false, false, true);
        for port in [5557_u16, 5554, 5812] {
            let quality: QualityManifest =
                toml::from_str(&format!("android_emulator_port = {port}\n")).expect("parses");
            let mut failures = Vec::new();
            validate(&quality, &caps, None, &mut failures);
            assert_eq!(failures.len(), 1, "{port}");
        }
    }

    #[test]
    fn product_steps_from_the_gate_listing_are_accepted() {
        let gate = parse_gate_steps(
            "openapi fast - always -\nwebkit-repeats web playwright selected -\nmobile-cpu-budgets mobile - selected cpu\n\nplaywright web - selected web-e2e\n",
        )
        .expect("listing parses");
        assert_eq!(
            gate.lanes,
            BTreeSet::from(["fast".into(), "mobile".into(), "web".into()])
        );
        assert!(gate.steps.contains("mobile-cpu-budgets"));
        assert!(gate.tokens.contains("cpu") && gate.tokens.contains("web-e2e"));
        let quality: QualityManifest = toml::from_str(
            "[affected]\n\"mobile/**\" = [\"mobile-cpu-budgets\", \"cpu\", \"playwright:@smoke\"]\n\"web/**\" = [\"rust-tests\", \"unknown:x\"]\n",
        )
        .expect("quality parses");
        let mut failures = Vec::new();
        validate(
            &quality,
            &capabilities(false, false, true),
            Some(&gate),
            &mut failures,
        );
        assert_eq!(
            failures,
            [
                "quality.affected `web/**` names unknown lane or step `rust-tests`",
                "quality.affected `web/**` names unknown lane or step `unknown:x`",
            ]
        );
    }

    #[test]
    fn light_names_must_be_lanes_or_steps_of_the_gate() {
        let gate = parse_gate_steps("doctor fast - always -\nplaywright web - selected web-e2e\n")
            .expect("listing parses");
        let quality: QualityManifest =
            toml::from_str("light = [\"web\", \"doctor\", \"web-e2e\", \"nope\"]\n")
                .expect("quality parses");
        let mut failures = Vec::new();
        validate(
            &quality,
            &capabilities(false, true, false),
            Some(&gate),
            &mut failures,
        );
        assert_eq!(
            failures,
            [
                "quality.light names unknown lane or step `web-e2e`",
                "quality.light names unknown lane or step `nope`",
            ]
        );
        let quality: QualityManifest =
            toml::from_str("light = [\"web\", \"nope\"]\n").expect("quality parses");
        let mut failures = Vec::new();
        validate(
            &quality,
            &capabilities(false, true, false),
            None,
            &mut failures,
        );
        assert_eq!(
            failures,
            ["quality.light names unknown lane or step `nope`"]
        );
    }

    #[test]
    fn resources_need_valid_names_and_known_members() {
        let gate = parse_gate_steps("doctor fast - always -\nplaywright web - selected web-e2e\n")
            .expect("listing parses");
        let quality: QualityManifest = toml::from_str(
            "[resources]\nandroid = [\"web\", \"nope\"]\ndocker-network = [\"playwright\"]\n\"Bad_Name\" = []\n[shared_resources]\ngpu = [\"gone\"]\n[creator_resources]\ndocker-network = [\"doctor\", \"missing\"]\n\"Net_Work\" = [\"web\"]\n",
        )
        .expect("quality parses");
        let mut failures = Vec::new();
        validate(
            &quality,
            &capabilities(false, true, false),
            Some(&gate),
            &mut failures,
        );
        assert_eq!(
            failures,
            [
                "quality.resources `Bad_Name` must start with a lowercase letter and hold only lowercase letters, digits and `-`",
                "quality.resources `android` names unknown lane or step `nope`",
                "quality.shared_resources `gpu` names unknown lane or step `gone`",
                "quality.creator_resources `Net_Work` must start with a lowercase letter and hold only lowercase letters, digits and `-`",
                "quality.creator_resources `docker-network` names unknown lane or step `missing`",
            ]
        );
    }

    #[test]
    fn creator_resources_parse_validate_and_round_trip() {
        let gate = parse_gate_steps("android-e2e mobile - selected -\n").expect("listing parses");
        let quality: QualityManifest =
            toml::from_str("[creator_resources]\ndocker-network = [\"android-e2e\"]\n")
                .expect("quality parses");
        assert_eq!(quality.creator_resources["docker-network"], ["android-e2e"]);
        let mut failures = Vec::new();
        validate(
            &quality,
            &capabilities(false, true, false),
            Some(&gate),
            &mut failures,
        );
        assert_eq!(failures, Vec::<String>::new());
        let text = toml::to_string(&quality).expect("quality serializes");
        assert!(text.contains("[creator_resources]"), "{text}");
        let empty = toml::to_string(&QualityManifest::default()).expect("default serializes");
        assert!(!empty.contains("creator_resources"), "{empty}");
    }

    #[test]
    fn malformed_gate_listings_are_rejected() {
        let error = parse_gate_steps("openapi fast always -\n").expect_err("four fields");
        assert!(error.contains("expected 5 fields"), "{error}");
    }

    #[test]
    fn gate_steps_come_from_the_product_script() {
        let directory = tempfile::tempdir().expect("temporary directory");
        assert!(list_gate_steps(directory.path()).is_none());
        let scripts = directory.path().join("scripts");
        std::fs::create_dir_all(&scripts).expect("scripts directory");
        std::fs::write(
            scripts.join("quality-gate.sh"),
            "[ \"$1\" = --list-steps ] || exit 3\necho 'doctor fast - always -'\n",
        )
        .expect("script");
        let gate = list_gate_steps(directory.path())
            .expect("script exists")
            .expect("listing runs");
        assert!(gate.steps.contains("doctor"));
        std::fs::write(scripts.join("quality-gate.sh"), "echo broken >&2\nexit 4\n")
            .expect("script");
        let error = list_gate_steps(directory.path())
            .expect("script exists")
            .expect_err("listing fails");
        assert!(error.contains("--list-steps failed: broken"), "{error}");
    }

    #[test]
    fn template_steps_follow_capabilities() {
        let template = include_str!("../../templates/common/__strict__/scripts/quality-gate.sh");
        let mut clerk = capabilities(false, false, true);
        clerk.auth = Some(AuthProvider::Clerk);
        let steps = template_steps(template, &clerk).expect("renders");
        assert!(steps.contains("expo-doctor") && steps.contains("mobile-bundle"));
        assert!(!steps.contains("rust-clippy") && !steps.contains("web-build"));
        assert!(!steps.contains("deploy-values"));
        let backend = template_steps(template, &capabilities(true, false, false)).expect("renders");
        assert!(backend.contains("deploy-values"));
        clerk.auth = Some(AuthProvider::Oidc);
        let steps = template_steps(template, &clerk).expect("renders");
        assert!(!steps.contains("mobile-bundle"));
        assert!(template_steps("no table", &clerk).is_err());
    }

    #[test]
    fn missing_template_steps_are_reported() {
        let template = BTreeSet::from(["expo-doctor".to_owned(), "doctor".to_owned()]);
        let gate = parse_gate_steps("doctor fast - always -\n").expect("parses");
        let mut failures = Vec::new();
        validate_template_steps(&template, &gate, &mut failures);
        assert_eq!(
            failures,
            [format!(
                "{GATE_SCRIPT} --list-steps lacks template steps for the declared capabilities: expo-doctor"
            )]
        );
    }
}
