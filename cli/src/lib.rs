pub mod architecture;
pub mod check;
pub mod cli;
mod clock;
pub mod compliance;
mod components;
pub mod continuity;
mod dockerfile;
mod doctor;
mod doctor_auth;
mod doctor_backend;
mod doctor_dependencies;
mod doctor_dev_ports;
mod doctor_files;
mod doctor_frontend;
mod doctor_gitops;
mod doctor_host;
mod doctor_layout;
mod doctor_mcp;
mod doctor_mobile_notes;
mod doctor_platform;
mod doctor_ports;
mod doctor_postgres;
mod doctor_screens;
#[cfg(test)]
mod doctor_tests;
mod doctor_walk;
mod doctor_web_api;
pub mod evidence;
mod gate_remote;
mod gate_settings;
mod gate_worker_caps;
mod generate;
mod identity;
pub mod keys;
mod manifest;
pub mod models;
pub mod observe;
mod openapi_client;
pub mod policy;
mod ports;
mod release_age;
pub mod release_check;
mod rust_paths;
pub mod security_txt;
pub mod tools;
mod ts_aliases;

pub use ports::{PortDeclaration, PortMapping};

pub use components::{Component, Components};
pub use dockerfile::{
    BackendImage, BackendManifest, BuildInput, Download, ImageVariant, PreBuildStep, RuntimeBinary,
    RuntimeFile, RuntimePackages, WebImage, WebManifest, WritableDirectory, generate_dockerfile,
    render_dockerfile, render_image_files, render_web_image,
};
pub use doctor::doctor;
pub use doctor_layout::{DoctorPaths, DoctorWaiver};
pub use generate::{
    NewOptions, SKILL_ROOTS, UNRENDERED_SKILL_DIRS, generate_flags, generate_gitops, generate_new,
    generate_scaffolds, plan_new, rendered_skills,
};
pub use manifest::{
    AnalyticsAdapter, AppManifest, AuthProvider, BaukitDependency, Capabilities, Dependencies,
    DocsPolicy, MANIFEST_SCHEMA_VERSION, Manifest, OpenApiCompatibility, OpenApiPaths,
    PlatformManifest, QualityManifest, QualityProfile, read_manifest,
};
pub use openapi_client::generate_openapi_client;
pub use release_age::release_age_excludes;

use include_dir::{Dir, include_dir};

static BACKEND_TEMPLATE: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/../templates/backend");
static COMMON_TEMPLATE: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/../templates/common");
static MOBILE_TEMPLATE: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/../templates/mobile");
static MCP_REMOTE_TEMPLATE: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/../templates/mcp-remote");
static WEB_TEMPLATE: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/../templates/web");
static PLATFORM_TEMPLATE: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/../templates/platform");
const STRICT_GATE_TEMPLATE: &str = "__strict__/scripts/quality-gate.sh";
static WORKER_TEMPLATE: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/../templates/worker");
const REMOTE_MCP_CLIENT_SCOPES: &str = include_str!("../resources/remote-mcp-client-scopes.json");

pub const TEMPLATE_VERSION: &str = include_str!("../../templates/VERSION").trim_ascii();

const OPENAPI_TYPESCRIPT_PACKAGE: &str = "openapi-typescript@7.13.0";
const MAX_APPLICATION_NAME_LEN: usize = 41;
const PLATFORM_MIGRATION_PATH: &str = "backend/migrations/0028_platform.sql";
const LAST_TEMPLATE_MIGRATION_VERSION: u64 = 27;

const EXPECTED_BACKEND_FILES: &[&str] = &[
    "README.md",
    "Makefile",
    ".dockerignore",
    ".cargo/config.toml",
    "compose.yaml",
    "deploy/values.yaml",
    ".agents/skills/baukit-backend/SKILL.md",
    ".claude/skills/baukit-backend/SKILL.md",
    "scripts/openapi.sh",
    "scripts/openapi-client.sh",
];

const EXPECTED_COMMON_FILES: &[&str] = &[
    "CLAUDE.md",
    "AGENTS.md",
    "CHANGELOG.md",
    ".github/workflows/ci.yml",
    "limits.json",
    "scripts/lockfiles.sh",
    "scripts/preflight.sh",
    "scripts/osv-resolved-lock.py",
    "scripts/osv-resolved-lock.test.py",
    "scripts/repo-lint.test.py",
    "scripts/rust-toolchain-pin.test.py",
    "scripts/step_count.py",
    "scripts/step_count.test.py",
    "docs/threat-model.md",
    "docs/README.md",
    "docs/adr/README.md",
];

const EXPECTED_STRICT_FILES: &[&str] = &[
    "scripts/quality-gate.sh",
    "scripts/baukit_cli.py",
    "scripts/gate.py",
    "scripts/gate.test.py",
    "scripts/gate_admission.py",
    "scripts/gate_admission.test.py",
    "scripts/gate_compiler.py",
    "scripts/gate_compiler.test.py",
    "scripts/gate_counts.py",
    "scripts/gate_counts.test.py",
    "scripts/gate_host.py",
    "scripts/gate_host.test.py",
    "scripts/gate_keeper.py",
    "scripts/gate_keeper.test.py",
    "scripts/gate_locks.py",
    "scripts/gate_locks.test.py",
    "scripts/gate_main_branch.py",
    "scripts/gate_main_branch.test.py",
    "scripts/gate_processes.py",
    "scripts/gate_remote.py",
    "scripts/gate_remote.test.py",
    "scripts/gate_remote_host.py",
    "scripts/gate_results.py",
    "scripts/gate_results.test.py",
    "scripts/gate_sched.py",
    "scripts/gate_sched.test.py",
    "scripts/gate_timing.py",
    "scripts/gate_timing.test.py",
    "scripts/test-inventory.py",
    "scripts/test-inventory.test.py",
    "scripts/test-inventory.toml",
];

const ENV_RECONCILIATION_FILES: &[&str] = &[
    "scripts/setup.sh",
    "scripts/reconcile-env.py",
    "scripts/reconcile-env.test.py",
];

const MARKDOWN_LINK_CHECK_FILES: &[&str] = &[
    "scripts/check-markdown-links.py",
    "scripts/check-markdown-links.test.py",
];

const EXPECTED_STRICT_BACKEND_FILES: &[&str] = &[
    "scripts/check-migrations-immutable.sh",
    "scripts/check-migrations-immutable.test.sh",
    "scripts/nightly-issue.py",
    "scripts/nightly-issue.test.py",
];

const EXPECTED_MOBILE_FILES: &[&str] = &[
    "mobile/package.json",
    "mobile/app.config.ts",
    "mobile/tsconfig.json",
    "mobile/metro.config.js",
    "mobile/eslint.config.js",
    "mobile/jest.config.cjs",
    "mobile/app/_layout.tsx",
    "mobile/app/(tabs)/_layout.tsx",
    "mobile/app/(tabs)/index.tsx",
    "mobile/scripts/generate-tokens.mjs",
    "mobile/src/action-button.tsx",
    "mobile/src/app-preference-state.ts",
    "mobile/src/app-shell.tsx",
    "mobile/src/api.ts",
    "mobile/src/localization/catalogs.test.ts",
    "mobile/src/localization/de.ts",
    "mobile/src/localization/en.ts",
    "mobile/src/localization/i18n.ts",
    "mobile/src/theme.ts",
    "mobile/src/tokens.ts",
    "mobile/src/record-store.ts",
];

/// Only the items screen without sign-in checks a limit.
const EXPECTED_MOBILE_NO_AUTH_FILES: &[&str] = &[
    "mobile/src/domain/limits.ts",
    "mobile/src/domain/limits.test.ts",
];

const EXPECTED_WEB_FILES: &[&str] = &[
    "scripts/with-loopback-network.sh",
    "scripts/with-loopback-network.test.py",
    "web/package.json",
    "web/index.html",
    "web/vite.config.ts",
    "web/tsconfig.json",
    "web/eslint.config.js",
    "web/vitest.config.ts",
    "web/src/App.tsx",
    "web/src/runtime-config.ts",
    "web/src/tokens.css",
    "web/e2e/playwright.config.ts",
    "web/e2e/qa.config.ts",
    "web/e2e/tsconfig.json",
    "web/e2e/tests/qa.ts",
    "web/e2e/tests/geometry.ts",
    "web/e2e/tests/console-warnings.ts",
    "web/e2e/tests/qa-axe.spec.ts",
    "web/e2e/tests/qa-keyboard.spec.ts",
    "web/e2e/tests/qa-overlay-dismiss.spec.ts",
    "web/e2e/tests/qa-submit-guards.spec.ts",
    "web/e2e/tests/qa-route-state.spec.ts",
    "web/e2e/tests/qa-auth-expiry.spec.ts",
    "web/e2e/tests/qa-auth-isolation.spec.ts",
    "web/e2e/tests/qa-scroll.spec.ts",
    "web/e2e/tests/qa-geometry.spec.ts",
    "web/e2e/tests/qa-console.spec.ts",
    "web/e2e/tests/qa-smoke.spec.ts",
];

const EXPECTED_AUTH_WEB_FILES: &[&str] = &[
    "web/src/auth.ts",
    "web/src/auth.test.ts",
    "web/src/local-data.ts",
    "web/src/persistence-lifecycle.ts",
];

const EXPECTED_TYPESCRIPT_DEPENDENCIES: &[&str] = &[
    "@baukit/a11y-core",
    "@baukit/api-runtime",
    "@baukit/data-contracts",
    "@baukit/navigation",
    "@baukit/ui-tokens",
];

const EXPECTED_MOBILE_TYPESCRIPT_DEPENDENCIES: &[&str] = &[
    "@baukit/data-contracts-expo-sqlite",
    "@baukit/localization-core",
    "@baukit/preferences-core",
];

/// Generated with every mobile app; doctor does not require them in existing products.
const MOBILE_PURCHASES_DEPENDENCIES: &[&str] =
    &["@baukit/purchases-core", "@baukit/purchases-revenuecat"];

const EXPECTED_MOBILE_AUTH_DEPENDENCIES: &[&str] = &["@baukit/auth-native"];
const EXPECTED_WEB_AUTH_DEPENDENCIES: &[&str] = &["@baukit/auth-web"];
const EXPECTED_WEB_AUTH_DEV_DEPENDENCIES: &[&str] = &["@baukit/auth-node"];
