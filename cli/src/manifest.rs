use std::{collections::BTreeMap, fs, io, path::Path};

use anyhow::{Context, Result, bail};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};

use crate::{
    components::Components,
    continuity::ContinuityManifest,
    dockerfile,
    dockerfile::{BackendManifest, WebManifest},
    doctor_layout::DoctorPaths,
    gate_settings,
    gate_worker_caps::GateManifest,
    ports::PortDeclaration,
};

pub const MANIFEST_SCHEMA_VERSION: u32 = 1;
pub(crate) const MANIFEST_PATH: &str = "baukit.toml";

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum AuthProvider {
    Oidc,
    Clerk,
    Workos,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum QualityProfile {
    #[default]
    Standard,
    Strict,
}

/// Whether the gate and CI run `baukit check docs`.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DocsPolicy {
    #[default]
    Off,
    Enforce,
}

/// Whether the strict gate compares the OpenAPI schema with the base revision.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum OpenApiCompatibility {
    #[default]
    Off,
    Report,
    Enforce,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Manifest {
    pub schema_version: u32,
    pub template_version: String,
    #[serde(default)]
    pub port_offset: u32,
    #[serde(default)]
    pub ports: BTreeMap<String, PortDeclaration>,
    pub app: AppManifest,
    #[serde(default)]
    pub quality: QualityManifest,
    #[serde(default, skip_serializing_if = "GateManifest::is_empty")]
    pub gate: GateManifest,
    #[serde(default)]
    pub auth: AuthManifest,
    pub capabilities: Capabilities,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<PlatformManifest>,
    pub dependencies: Dependencies,
    pub openapi: OpenApiPaths,
    #[serde(default, skip_serializing_if = "DoctorPaths::is_empty")]
    pub doctor: DoctorPaths,
    #[serde(default, skip_serializing_if = "BackendManifest::is_empty")]
    pub backend: BackendManifest,
    #[serde(default, skip_serializing_if = "WebManifest::is_empty")]
    pub web: WebManifest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gitops: Option<GitopsManifest>,
    #[serde(default, skip_serializing_if = "PostgresManifest::is_default")]
    pub postgres: PostgresManifest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continuity: Option<ContinuityManifest>,
    #[serde(default, skip_serializing_if = "ReleaseManifest::is_default")]
    pub release: ReleaseManifest,
    #[serde(default, skip_serializing_if = "ProofsManifest::is_default")]
    pub proofs: ProofsManifest,
}

/// Proof settings that `baukit check proofs` reads.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProofsManifest {
    #[serde(default)]
    pub caps: ProofCaps,
}

impl ProofsManifest {
    fn is_default(&self) -> bool {
        self == &Self::default()
    }
}

/// The most proofs of each kind a product keeps (ADR 0027). A cap above its default needs a
/// `reason`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields, default)]
pub struct ProofCaps {
    pub kani_harnesses: usize,
    pub verus_twins: usize,
    pub fuzz_targets: usize,
    pub tla_models: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl Default for ProofCaps {
    fn default() -> Self {
        Self {
            kani_harnesses: 8,
            verus_twins: 2,
            fuzz_targets: 6,
            tla_models: 2,
            reason: None,
        }
    }
}

/// Where the product stands on its way to production.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseManifest {
    /// Real users depend on the product, so `baukit check docs` fails on a `TODO(owner)` row
    /// left in the threat model and `baukit check data-inventory` on the account deletion link of
    /// the template.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub live: bool,
}

impl ReleaseManifest {
    /// Reads `[release]` from `baukit.toml` under `root` without the rest of the manifest. A
    /// product without the file or the section is not live.
    pub(crate) fn read(root: &Path) -> Result<Self> {
        let path = root.join("baukit.toml");
        let source = match fs::read_to_string(&path) {
            Ok(source) => source,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => {
                return Err(error).with_context(|| format!("failed to read {}", path.display()));
            }
        };
        let manifest =
            toml::from_str(&source).with_context(|| format!("invalid {}", path.display()))?;
        Self::from_table(&manifest)
    }

    pub(crate) fn from_table(manifest: &toml::Table) -> Result<Self> {
        manifest.get("release").map_or_else(
            || Ok(Self::default()),
            |section| {
                section
                    .clone()
                    .try_into()
                    .context("invalid `[release]` in baukit.toml")
            },
        )
    }

    fn is_default(&self) -> bool {
        self == &Self::default()
    }
}

/// How the database owner that runs migrations is set up in the dev stack, the tests and a
/// dedicated CNPG cluster. The owner is never a superuser.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PostgresManifest {
    /// Gives the owner `CREATEROLE`, for migrations that create, grant and switch into their own
    /// roles. Only dedicated Postgres supports it; doctor rejects it with shared Postgres.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub owner_create_role: bool,
}

impl PostgresManifest {
    fn is_default(&self) -> bool {
        self == &Self::default()
    }
}

pub const DEFAULT_GITOPS_DOMAIN: &str = "lab.example.com";
pub const DEFAULT_GITOPS_REGISTRY: &str = "ghcr.io/example";

/// Which repository builds, signs and pins the product's images.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ReleasedBy {
    #[default]
    Product,
    External,
}

/// Where the `deploy/gitops` overlays point: the lab domain, the image registry and the realm.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GitopsManifest {
    /// Testing serves `<app>-testing.<domain>`, production `<app>.<domain>`.
    pub domain: String,
    /// Image prefix; images are `<registry>/<app>-<process>`.
    pub registry: String,
    /// Optional lab registry prefix; when set the overlays pull `<lab_registry>/<app>-<process>`
    /// and the release copies each signed image there by digest after pushing to `registry`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lab_registry: Option<String>,
    /// Keycloak base URL; defaults to `https://id.<domain>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_url: Option<String>,
    /// Realm name; defaults to the app name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub realm: Option<String>,
    /// `external` leaves the release workflows, scripts and overlays out of the template.
    #[serde(default)]
    pub released_by: ReleasedBy,
}

impl Default for GitopsManifest {
    fn default() -> Self {
        Self {
            domain: DEFAULT_GITOPS_DOMAIN.to_owned(),
            registry: DEFAULT_GITOPS_REGISTRY.to_owned(),
            lab_registry: None,
            identity_url: None,
            realm: None,
            released_by: ReleasedBy::default(),
        }
    }
}

impl GitopsManifest {
    /// # Errors
    ///
    /// Fails when the domain or registry holds characters that are unsafe in hostnames, YAML or
    /// shell, or the identity URL is not https.
    pub fn validate(&self) -> Result<()> {
        let hostname = |value: &str| {
            !value.is_empty()
                && value.bytes().all(|byte| {
                    byte.is_ascii_lowercase()
                        || byte.is_ascii_digit()
                        || matches!(byte, b'.' | b'-')
                })
        };
        anyhow::ensure!(
            hostname(&self.domain),
            "gitops.domain `{}` must be a lowercase DNS name",
            self.domain
        );
        anyhow::ensure!(
            self.registry.split('/').all(hostname),
            "gitops.registry `{}` must be a lowercase registry path such as ghcr.io/owner",
            self.registry
        );
        if let Some(lab_registry) = &self.lab_registry {
            anyhow::ensure!(
                lab_registry.split('/').all(hostname),
                "gitops.lab_registry `{lab_registry}` must be a lowercase registry path such as registry.lab.example.com/owner"
            );
        }
        if let Some(url) = &self.identity_url {
            let valid = url
                .strip_prefix("https://")
                .and_then(|rest| rest.split('/').next())
                .is_some_and(hostname)
                && url.bytes().all(|byte| {
                    byte.is_ascii_graphic() && !matches!(byte, b'"' | b'\'' | b'`' | b'$' | b'\\')
                });
            anyhow::ensure!(
                valid,
                "gitops.identity_url `{url}` must be an https URL with a lowercase host"
            );
        }
        if let Some(realm) = &self.realm {
            anyhow::ensure!(
                hostname(realm),
                "gitops.realm `{realm}` must hold lowercase letters, digits, `.` and `-`"
            );
        }
        Ok(())
    }

    /// The registry the overlays pull from: the lab registry when set, else `registry`.
    pub fn pull_registry(&self) -> &str {
        self.lab_registry.as_deref().unwrap_or(&self.registry)
    }

    pub fn resolved_identity_url(&self) -> String {
        self.identity_url.clone().map_or_else(
            || format!("https://id.{}", self.domain),
            |url| url.trim_end_matches('/').to_owned(),
        )
    }
}

/// Generation metadata only. Hub settings belong in backend runtime config.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PlatformManifest {
    pub migration: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct AppManifest {
    pub name: String,
}

/// Auth generation settings that are not part of the provider choice.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AuthManifest {
    /// Keycloak login theme name the realm and the theme browser suite use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login_theme: Option<String>,
    /// Keycloak client of the mobile app; defaults to `<app>-mobile`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mobile_client_id: Option<String>,
    /// Path of the mobile app's OIDC redirect URI after `<scheme>://`; defaults to `oauth`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mobile_redirect_path: Option<String>,
    /// Lets people create an account in the Keycloak realm and offers it on the sign-in screens.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub open_registration: bool,
}

pub const DEFAULT_LOGIN_THEME: &str = "baukit-accessible";

impl AuthManifest {
    /// # Errors
    ///
    /// Fails when the theme name has characters outside letters, digits, `.`, `_` and `-`.
    pub fn resolved_login_theme(&self) -> Result<&str> {
        let theme = self.login_theme.as_deref().unwrap_or(DEFAULT_LOGIN_THEME);
        let valid = theme
            .chars()
            .next()
            .is_some_and(|first| first.is_ascii_alphanumeric())
            && theme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
        anyhow::ensure!(
            valid,
            "auth.login_theme `{theme}` must start with a letter or digit and hold only letters, digits, `.`, `_` and `-`"
        );
        Ok(theme)
    }

    /// # Errors
    ///
    /// Fails when the client id has characters outside letters, digits, `.`, `_` and `-`.
    pub fn resolved_mobile_client_id(&self, app_name: &str) -> Result<String> {
        let Some(client) = self.mobile_client_id.as_deref() else {
            return Ok(format!("{app_name}-mobile"));
        };
        anyhow::ensure!(
            is_safe_segment(client),
            "auth.mobile_client_id `{client}` must start with a letter or digit and hold only letters, digits, `.`, `_` and `-`"
        );
        Ok(client.to_owned())
    }

    /// # Errors
    ///
    /// Fails unless the path is one or more `/`-separated segments of letters, digits, `.`, `_` and `-`.
    pub fn resolved_mobile_redirect_path(&self) -> Result<&str> {
        let path = self
            .mobile_redirect_path
            .as_deref()
            .unwrap_or(DEFAULT_MOBILE_REDIRECT_PATH);
        anyhow::ensure!(
            path.split('/').all(is_safe_segment),
            "auth.mobile_redirect_path `{path}` must be `/`-separated segments that start with a letter or digit and hold only letters, digits, `.`, `_` and `-`, without a leading or trailing `/`"
        );
        Ok(path)
    }

    /// # Errors
    ///
    /// Fails when registration is open but the accounts are not in a Keycloak realm.
    pub fn resolved_open_registration(&self, provider: Option<AuthProvider>) -> Result<bool> {
        anyhow::ensure!(
            !self.open_registration || provider == Some(AuthProvider::Oidc),
            "auth.open_registration needs the `oidc` provider; Clerk and WorkOS open registration in their dashboards"
        );
        Ok(self.open_registration)
    }
}

pub const DEFAULT_MOBILE_REDIRECT_PATH: &str = "oauth";

fn is_safe_segment(value: &str) -> bool {
    value
        .chars()
        .next()
        .is_some_and(|first| first.is_ascii_alphanumeric())
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct QualityManifest {
    #[serde(default)]
    pub profile: QualityProfile,
    #[serde(default = "default_backend_coverage_lines")]
    pub backend_coverage_lines: u8,
    #[serde(default)]
    pub critical_paths: Vec<String>,
    #[serde(default = "default_webkit_repeats")]
    pub webkit_repeats: u8,
    /// Playwright config under `web/` that repeats the critical paths, for specs that need a
    /// running stack. The gate runs it outside the loopback-only namespace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webkit_config: Option<String>,
    #[serde(default)]
    pub full_stack_e2e: bool,
    #[serde(default)]
    pub openapi_compatibility: OpenApiCompatibility,
    #[serde(default)]
    pub docs_policy: DocsPolicy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub android_emulator_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub android_emulators: Option<u8>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub android_wifi: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub android_engine: Option<gate_settings::android_engine::AndroidEngine>,
    #[serde(default)]
    pub gate_budget_minutes: gate_settings::GateBudgetMinutes,
    #[serde(default)]
    pub affected: BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub affected_replaces: Vec<String>,
    #[serde(default)]
    pub shared: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub docs_only: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shell_lint_exclude: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub light: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub resources: BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub shared_resources: BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub creator_resources: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub ci: gate_settings::CiSettings,
    #[serde(default, skip_serializing_if = "is_default_cache")]
    pub cache: gate_settings::CacheSettings,
    #[serde(default, skip_serializing_if = "is_default_admission")]
    pub admission: gate_settings::AdmissionSettings,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub step_costs: BTreeMap<String, gate_settings::StepCost>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub jobserver: bool,
    #[serde(default, skip_serializing_if = "is_default_tiers")]
    pub tiers: gate_settings::tiers::TierSettings,
    /// Files under `backend/` whose mutants `scripts/mutants.py` tests before the rest.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mutants_first: Vec<String>,
    /// The budget table as written. `scripts/mutants.py` reads it, and doctor checks it by its rules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mutants_budget_seconds: Option<toml::Value>,
    /// Holder commands by server name as written, for `scripts/mutants.py`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mutants_fixtures: Option<toml::Value>,
    /// Steps that may check nothing, each with the reason.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub allow_empty: BTreeMap<String, String>,
}

fn is_default_tiers(tiers: &gate_settings::tiers::TierSettings) -> bool {
    *tiers == gate_settings::tiers::TierSettings::default()
}

fn is_default_admission(admission: &gate_settings::AdmissionSettings) -> bool {
    *admission == gate_settings::AdmissionSettings::default()
}

fn is_default_cache(cache: &gate_settings::CacheSettings) -> bool {
    *cache == gate_settings::CacheSettings::default()
}

impl Default for QualityManifest {
    fn default() -> Self {
        Self {
            profile: QualityProfile::Standard,
            backend_coverage_lines: default_backend_coverage_lines(),
            critical_paths: Vec::new(),
            webkit_repeats: default_webkit_repeats(),
            webkit_config: None,
            full_stack_e2e: false,
            openapi_compatibility: OpenApiCompatibility::Off,
            docs_policy: DocsPolicy::Off,
            android_emulator_port: None,
            android_emulators: None,
            android_wifi: false,
            android_engine: None,
            gate_budget_minutes: gate_settings::GateBudgetMinutes::default(),
            affected: BTreeMap::new(),
            affected_replaces: Vec::new(),
            shared: Vec::new(),
            docs_only: Vec::new(),
            shell_lint_exclude: Vec::new(),
            light: Vec::new(),
            resources: BTreeMap::new(),
            shared_resources: BTreeMap::new(),
            creator_resources: BTreeMap::new(),
            ci: gate_settings::CiSettings::default(),
            cache: gate_settings::CacheSettings::default(),
            admission: gate_settings::AdmissionSettings::default(),
            step_costs: BTreeMap::new(),
            jobserver: false,
            tiers: gate_settings::tiers::TierSettings::default(),
            mutants_first: Vec::new(),
            mutants_budget_seconds: None,
            mutants_fixtures: None,
            allow_empty: BTreeMap::new(),
        }
    }
}

pub(crate) const fn default_backend_coverage_lines() -> u8 {
    70
}

pub(crate) const fn default_webkit_repeats() -> u8 {
    3
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Capabilities {
    #[serde(default)]
    pub analytics: AnalyticsAdapter,
    #[serde(flatten)]
    pub components: Components,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<AuthProvider>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AnalyticsAdapter {
    Posthog,
    #[default]
    None,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Dependencies {
    pub baukit: BaukitDependency,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "source", rename_all = "lowercase")]
pub enum BaukitDependency {
    Path { path: String },
    Git { git: String, tag: String },
    Registry { version: String },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct OpenApiPaths {
    pub schema: String,
    #[serde(default)]
    pub consumers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub typescript: Option<String>,
    /// Breaking changes `make contract-breaking` lets pass once the product is live or 1.0.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub breaking_waivers: Vec<BreakingWaiver>,
}

/// One oasdiff breaking change, named by rule id and operation, that a product accepts on purpose.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BreakingWaiver {
    /// The oasdiff rule id, such as `response-property-removed`.
    pub id: String,
    /// The method and path, such as `GET /v1/items`.
    pub operation: String,
    pub reason: String,
    /// The day the waiver was granted, as `YYYY-MM-DD`.
    pub date: String,
}

impl OpenApiPaths {
    fn validate(&self) -> Result<()> {
        for waiver in &self.breaking_waivers {
            if waiver.id.trim().is_empty() || waiver.operation.trim().is_empty() {
                bail!("[openapi] breaking_waivers entries need an id and an operation");
            }
            if waiver.reason.trim().is_empty() {
                bail!(
                    "[openapi] breaking_waivers entry {} {} needs a reason",
                    waiver.id,
                    waiver.operation
                );
            }
            if !is_iso_date(&waiver.date) {
                bail!(
                    "[openapi] breaking_waivers entry {} {} needs date = \"YYYY-MM-DD\", got {:?}",
                    waiver.id,
                    waiver.operation,
                    waiver.date
                );
            }
        }
        Ok(())
    }

    pub fn consumers(&self) -> Vec<&str> {
        if self.consumers.is_empty() {
            self.typescript.iter().map(String::as_str).collect()
        } else {
            self.consumers.iter().map(String::as_str).collect()
        }
    }
}

/// Reads and validates `baukit.toml` at `root`.
///
/// # Errors
///
/// Fails when the file cannot be read, is not valid TOML for [`Manifest`], or its
/// backend image section does not validate.
pub fn read_manifest(root: &Path) -> Result<Manifest> {
    let path = root.join(MANIFEST_PATH);
    let source = fs::read_to_string(&path).with_context(|| {
        format!(
            "could not read {}; run this command at a generated product root",
            path.display()
        )
    })?;
    let manifest: Manifest =
        toml::from_str(&source).with_context(|| format!("could not parse {}", path.display()))?;
    dockerfile::validate(&manifest)?;
    dockerfile::validate_web_image(&manifest)?;
    manifest.gate.validate()?;
    manifest.openapi.validate()?;
    if let Some(continuity) = &manifest.continuity {
        continuity.validate()?;
    }
    Ok(manifest)
}

fn is_iso_date(text: &str) -> bool {
    let parts: Vec<&str> = text.split('-').collect();
    let [year, month, day] = parts.as_slice() else {
        return false;
    };
    let digits = |part: &str, width: usize| {
        part.len() == width && part.bytes().all(|byte| byte.is_ascii_digit())
    };
    if !(digits(year, 4) && digits(month, 2) && digits(day, 2)) {
        return false;
    }
    matches!(month.parse::<u8>(), Ok(1..=12)) && matches!(day.parse::<u8>(), Ok(1..=31))
}
