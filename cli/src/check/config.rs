use std::{collections::BTreeMap, fs, io, path::Path};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;

use super::{
    comments::SuppressionKind, exceptions::Settings, login_theme::LoginThemeSection,
    models::ModelsSection, overflow::OverflowSection, protocols::ProtocolsSection,
};

pub const CONFIG_FILE: &str = "baukit-check.toml";
pub const DEFAULT_RUST_MAX_LINES: usize = 1000;
pub const DEFAULT_TS_MAX_LINES: usize = 500;
pub const DEFAULT_MAX_DOC_LINES: usize = 400;

/// Settings read from `baukit-check.toml` at the checked root.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckConfig {
    #[serde(default)]
    pub file_size: FileSizeConfig,
    #[serde(default)]
    pub suppressions: SuppressionsConfig,
    pub observability: Option<ObservabilityConfig>,
    #[serde(default)]
    pub policy: PolicyConfig,
    #[serde(default)]
    pub docs: DocsConfig,
    #[serde(default)]
    pub models: Settings<ModelsSection>,
    #[serde(default)]
    pub mutants: MutantsConfig,
    #[serde(default)]
    pub maintenance: MaintenanceConfig,
    #[serde(default, rename = "data-inventory")]
    pub data_inventory: DataInventoryConfig,
    #[serde(default, rename = "test-programs")]
    pub test_programs: TestProgramsConfig,
    #[serde(default)]
    pub patterns: PatternsConfig,
    #[serde(default)]
    pub protocols: Settings<ProtocolsSection>,
    #[serde(default)]
    pub overflow: Settings<OverflowSection>,
    #[serde(default, rename = "login-theme")]
    pub login_theme: Settings<LoginThemeSection>,
    #[serde(default)]
    pub security: SecurityConfig,
    #[serde(default)]
    pub localization: LocalizationConfig,
}

/// Settings for `baukit check localization`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct LocalizationConfig {
    /// Reference locale whose keys and placeholders other locales must match (defaults to `"en"`).
    #[serde(default)]
    pub reference: Option<String>,
    /// Locales to validate, including the reference locale.
    #[serde(default)]
    pub locales: Vec<String>,
    /// Repository-relative glob patterns containing `{locale}`.
    #[serde(default)]
    pub catalogs: Vec<String>,
    /// Exact values or dotted keys allowed to remain identical to the reference locale.
    #[serde(default)]
    pub allowed_identical: Vec<String>,
}

/// Settings for `baukit check security`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct SecurityConfig {
    /// Repository-relative manifests that pass secrets through the environment, each with the
    /// reason. Each must still do so.
    #[serde(default)]
    pub env_secrets: BTreeMap<String, String>,
}

/// Settings for `baukit check maintenance`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct MaintenanceConfig {
    /// Tables whose expired rows stay, each with the reason. Each must be a table that needs a
    /// purge and has none.
    #[serde(default)]
    pub unpurged_tables: BTreeMap<String, String>,
}

/// Settings for `baukit check data-inventory`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct DataInventoryConfig {
    /// Synced tables with a unique key that leaves out the owner, each with the reason why another
    /// account learns nothing from it. Each must have such a key.
    #[serde(default)]
    pub global_keys: BTreeMap<String, String>,
}

/// Settings for `baukit check test-programs`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct TestProgramsConfig {
    /// First files of test programs that build the router with several port sets, each with the
    /// reason why one set cannot serve its tests. Each must have more than one.
    #[serde(default)]
    pub port_sets: BTreeMap<String, String>,
}

/// Settings for `baukit check patterns`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct PatternsConfig {
    /// Directory names under `backend/crates/` that hold adapters, such as a bank or protocol
    /// client, each with the reason. `rust-ambient-time-rng` skips them. Each must match a finding.
    #[serde(default)]
    pub adapter_crates: BTreeMap<String, String>,
    /// Tables whose rows have no owner, each with the reason. `rust-sql-unscoped-by-id` skips
    /// queries on them. Each must match a query.
    #[serde(default)]
    pub global_tables: BTreeMap<String, String>,
}

/// The budget of `exclude_re` and `exclude_globs` entries across the cargo-mutants configs.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct MutantsConfig {
    /// How many entries may exist. It only goes down.
    #[serde(default)]
    pub max_excludes: usize,
}

/// Exceptions to `baukit check docs`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default, rename_all = "kebab-case")]
pub struct DocsConfig {
    /// The most lines a doc may have. A longer one needs a `length` waiver.
    pub max_lines: usize,
    /// Why `max_lines` is above its default. Without it the default applies.
    pub max_lines_reason: Option<String>,
    pub waivers: Vec<DocsWaiver>,
}

impl Default for DocsConfig {
    fn default() -> Self {
        Self {
            max_lines: DEFAULT_MAX_DOC_LINES,
            max_lines_reason: None,
            waivers: Vec::new(),
        }
    }
}

/// One accepted `baukit check docs` finding. A waiver without a reason is itself a finding.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DocsWaiver {
    /// Repository-relative path of the file the finding names.
    pub path: String,
    pub kind: DocsFindingKind,
    pub reason: Option<String>,
}

/// What `baukit check docs` found wrong with a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DocsFindingKind {
    Unindexed,
    Adr,
    Plan,
    PlanReference,
    Tracker,
    StatusLog,
    StaleVersion,
    Length,
    HomePath,
    ThreatModelTodo,
}

impl DocsFindingKind {
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Unindexed => "unindexed",
            Self::Adr => "adr",
            Self::Plan => "plan",
            Self::PlanReference => "plan-reference",
            Self::Tracker => "tracker",
            Self::StatusLog => "status-log",
            Self::StaleVersion => "stale-version",
            Self::Length => "length",
            Self::HomePath => "home-path",
            Self::ThreatModelTodo => "threat-model-todo",
        }
    }
}

/// How `baukit policy check` reads `deploy/values.yaml` and the `deploy/gitops` overlays.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct PolicyConfig {
    /// Top-level `deploy/values.yaml` keys that hold values for another chart, not baukit-app.
    #[serde(default)]
    pub sibling_values: Vec<String>,
    /// Namespaces of the overlays that are no tenants. The tenant policies skip them, with a note.
    #[serde(default)]
    pub non_tenant_namespaces: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct FileSizeConfig {
    #[serde(default = "default_rust_max_lines")]
    pub rust_max_lines: usize,
    #[serde(default = "default_ts_max_lines")]
    pub ts_max_lines: usize,
    #[serde(default)]
    pub allowlist: BTreeMap<String, usize>,
}

impl Default for FileSizeConfig {
    fn default() -> Self {
        Self {
            rust_max_lines: DEFAULT_RUST_MAX_LINES,
            ts_max_lines: DEFAULT_TS_MAX_LINES,
            allowlist: BTreeMap::new(),
        }
    }
}

const fn default_rust_max_lines() -> usize {
    DEFAULT_RUST_MAX_LINES
}

const fn default_ts_max_lines() -> usize {
    DEFAULT_TS_MAX_LINES
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SuppressionsConfig {
    #[serde(default)]
    pub max: BTreeMap<SuppressionKind, usize>,
}

/// Where a product keeps its dashboards, Prometheus rules and metric-emitting source.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct ObservabilityConfig {
    /// Dashboard JSON files, or directories whose `*.json` files are dashboards.
    #[serde(default)]
    pub dashboards: Vec<String>,
    /// Alert and recording rule files, or directories whose `*.yml`/`*.yaml` files are rules.
    #[serde(default)]
    pub rules: Vec<String>,
    /// Directories whose Rust files emit metrics through the `metrics` macros.
    #[serde(default)]
    pub sources: Vec<String>,
    /// Metric lists in the `check-metric-names.py --allowlist` format.
    #[serde(default)]
    pub metrics: Vec<String>,
    /// Fixed datasource uids a dashboard may name instead of a datasource variable.
    #[serde(default)]
    pub datasource_uids: Vec<String>,
    /// Prefix every product metric emitted from `sources` must start with.
    pub metric_prefix: Option<String>,
    /// Further packs, each checked alone against its own metric lists.
    #[serde(default)]
    pub packs: Vec<ObservabilityPack>,
    /// Directory holding `<slug>.md` for each `runbook_url: RUNBOOK_BASE_URL/<slug>` in `rules`.
    pub runbooks: Option<String>,
    /// Further rule files or directories whose alerts need runbooks but are not PromQL, such as Loki rules.
    #[serde(default)]
    pub runbook_rules: Vec<String>,
}

/// A pack of dashboards and rules with its own allowed metrics, such as one over third-party metrics.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct ObservabilityPack {
    #[serde(default)]
    pub dashboards: Vec<String>,
    #[serde(default)]
    pub rules: Vec<String>,
    /// Metric lists in the `check-metric-names.py --allowlist` format.
    #[serde(default)]
    pub metrics: Vec<String>,
    /// Whether the pack may query Baukit's metric catalog; `false` matches `--no-catalog`.
    #[serde(default = "default_catalog")]
    pub catalog: bool,
    /// Directory holding `<slug>.md` for each `runbook_url: RUNBOOK_BASE_URL/<slug>` in `rules`.
    pub runbooks: Option<String>,
    /// Further rule files or directories whose alerts need runbooks but are not PromQL.
    #[serde(default)]
    pub runbook_rules: Vec<String>,
}

const fn default_catalog() -> bool {
    true
}

impl CheckConfig {
    /// Reads `baukit-check.toml` under `root`; a missing file yields the defaults.
    ///
    /// # Errors
    ///
    /// Returns an error when the file cannot be read, does not parse, or raises a limit above
    /// its default.
    pub fn load(root: &Path) -> Result<Self> {
        let path = root.join(CONFIG_FILE);
        let source = match fs::read_to_string(&path) {
            Ok(source) => source,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => {
                return Err(error).with_context(|| format!("failed to read {}", path.display()));
            }
        };
        let config: Self =
            toml::from_str(&source).with_context(|| format!("invalid {}", path.display()))?;
        config.validate()?;
        Ok(config)
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            self.file_size.rust_max_lines <= DEFAULT_RUST_MAX_LINES,
            "{CONFIG_FILE}: file-size rust-max-lines may only be lowered below {DEFAULT_RUST_MAX_LINES}"
        );
        ensure!(
            self.file_size.ts_max_lines <= DEFAULT_TS_MAX_LINES,
            "{CONFIG_FILE}: file-size ts-max-lines may only be lowered below {DEFAULT_TS_MAX_LINES}"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_yields_defaults() -> Result<()> {
        let root = tempfile::tempdir()?;
        let config = CheckConfig::load(root.path())?;
        assert_eq!(config.file_size.rust_max_lines, DEFAULT_RUST_MAX_LINES);
        assert!(config.suppressions.max.is_empty());
        Ok(())
    }

    #[test]
    fn raising_a_limit_is_rejected() -> Result<()> {
        let root = tempfile::tempdir()?;
        fs::write(
            root.path().join(CONFIG_FILE),
            "[file_size]\nts-max-lines = 501\n",
        )?;
        let error = CheckConfig::load(root.path())
            .err()
            .context("expected an error")?;
        assert!(error.to_string().contains("only be lowered"));
        Ok(())
    }

    #[test]
    fn policy_keys_parse() -> Result<()> {
        let root = tempfile::tempdir()?;
        fs::write(
            root.path().join(CONFIG_FILE),
            "[policy]\nsibling-values = [\"suite\"]\nnon-tenant-namespaces = [\"devices\"]\n",
        )?;
        let config = CheckConfig::load(root.path())?;
        assert_eq!(config.policy.sibling_values, ["suite"]);
        assert_eq!(config.policy.non_tenant_namespaces, ["devices"]);
        Ok(())
    }

    #[test]
    fn an_unknown_suppression_kind_is_rejected_with_the_known_ones() -> Result<()> {
        let error = toml::from_str::<CheckConfig>("[suppressions.max]\nrust-alow = 2\n")
            .err()
            .context("expected an error")?;
        assert!(error.message().contains("`rust-alow`"), "{error}");
        for kind in SuppressionKind::ALL {
            let key = kind.key();
            assert!(error.message().contains(&format!("`{key}`")), "{error}");
            let config: CheckConfig = toml::from_str(&format!("[suppressions.max]\n{key} = 2\n"))?;
            assert_eq!(config.suppressions.max.get(&kind), Some(&2));
        }
        Ok(())
    }

    #[test]
    fn unknown_keys_are_rejected() -> Result<()> {
        let root = tempfile::tempdir()?;
        fs::write(root.path().join(CONFIG_FILE), "[file_size]\nmax = 2\n")?;
        assert!(CheckConfig::load(root.path()).is_err());
        Ok(())
    }
}
