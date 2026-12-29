//! The `baukit` command line, as clap parses it.

use std::path::PathBuf;

use clap::{Args, CommandFactory, Parser, Subcommand};

use crate::{
    AuthProvider, Component, Components, QualityProfile, check::rule_names,
    platform::render::ChartAccess, release_check::RegistryAddress,
};

/// The full clap command tree, for help output and documentation tests.
#[must_use]
pub fn command() -> clap::Command {
    Cli::command()
}

fn rules_help() -> String {
    format!("Rules to run: {}. Default: all.", rule_names().join(", "))
}

#[derive(Debug, Parser)]
#[command(
    name = "baukit",
    version = crate::TEMPLATE_VERSION,
    about = "Generate and maintain Baukit products"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Generate a new product.
    New(NewCommand),
    /// Validate the generated product in the current directory.
    Doctor,
    /// Generate derived product artifacts.
    Generate {
        #[command(subcommand)]
        command: GenerateCommand,
    },
    /// Enforce the shared baukit rules; exits 1 on findings, 2 on usage or config errors.
    Check(CheckCommand),
    /// Run the Kyverno policies offline over the product's deploy renders.
    Policy {
        #[command(subcommand)]
        command: PolicyCommand,
    },
    /// Check a release before Flux applies it.
    Release {
        #[command(subcommand)]
        command: ReleaseCommand,
    },
    /// Work with the control catalog in compliance/controls.toml.
    Compliance {
        #[command(subcommand)]
        command: ComplianceCommand,
    },
    /// Collect the SBOMs, VEX, provenance, gate summary, policy reports, signed restore drill
    /// records and the control matrix of a release into one signed archive.
    Evidence(EvidenceCommand),
    /// Work with the TLA+ models in models/.
    Models {
        #[command(subcommand)]
        command: ModelsCommand,
    },
    /// Replace the root key of the data keys in a SOPS file, and see which root keys it holds.
    Keys {
        #[command(subcommand)]
        command: KeysCommand,
    },
    /// Read-only, redacted queries against Alertmanager, Prometheus, Loki and Tempo for triage.
    Observe(crate::observe::ObserveCommand),
    /// Render docs/architecture.md from the manifest, data inventory, deploy values, network
    /// policies, OpenAPI schema and models; exits 1 with `--check` when the file is stale.
    Architecture(ArchitectureCommand),
    /// Work with a whole platform from the checkout of its GitOps repository.
    Platform {
        #[command(subcommand)]
        command: PlatformCommand,
    },
}

#[derive(Debug, Subcommand)]
pub enum PlatformCommand {
    /// Map which app calls which app, platform part and external service, from the manifests of the
    /// GitOps repository and of every app. Needs flux, helm and kustomize, and no cluster.
    Architecture(PlatformArchitectureCommand),
    /// Read from the Prometheus of a cluster which calls were seen, write them to `observed.json`
    /// and compare them with the declared calls of the map. Needs kubectl.
    Observe(PlatformObserveCommand),
}

#[derive(Debug, Args)]
#[command(group(clap::ArgGroup::new("mode").required(true).args(["write", "check"])))]
pub struct PlatformArchitectureCommand {
    /// Root of the GitOps repository.
    #[arg(long, default_value = ".")]
    pub root: PathBuf,
    /// Folder of the cluster in it, such as clusters/example. Default: the only folder in clusters/.
    #[arg(long)]
    pub cluster: Option<String>,
    /// Folder with a checkout of every app, each under the name of its repository. Default: the
    /// parent of the root.
    #[arg(long)]
    pub checkouts: Option<PathBuf>,
    /// Folder with the downloaded charts, relative to the root.
    #[arg(long, default_value = ".helm-cache")]
    pub chart_cache: PathBuf,
    /// Write the page, its JSON file and the lock.
    #[arg(long)]
    pub write: bool,
    /// With --write: move every app to the newest commit that its checkout has fetched.
    #[arg(long, conflicts_with = "check")]
    pub update: bool,
    /// Compare the committed files with a fresh render of the locked commits and name every arrow
    /// that changed.
    #[arg(long)]
    pub check: bool,
    /// Whether charts may come from the network. Default: fetch with --write, cached with --check.
    #[arg(long, value_enum)]
    pub charts: Option<ChartAccess>,
    /// Also draw every picture of the page as a PNG file into this folder. Installs the pinned
    /// merman-cli and font into .tools of the root, or into `BAUKIT_TOOLS_DIR`.
    #[arg(long, value_name = "DIR")]
    pub png: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct PlatformObserveCommand {
    /// Kubeconfig of the cluster. The current context is never used.
    #[arg(long)]
    pub kubeconfig: PathBuf,
    /// Root of the GitOps repository.
    #[arg(long, default_value = ".")]
    pub root: PathBuf,
    /// Also write a `PrometheusRule` with every declared destination to this file below the root.
    /// The alert on an undeclared destination needs it.
    #[arg(long)]
    pub destinations_rule: Option<PathBuf>,
}

#[derive(Debug, Subcommand)]
pub enum KeysCommand {
    /// Make a root key, move the current one to `previous`, and encrypt the file for its age recipients.
    /// Needs `sops` and the private age key. Changes nothing while an earlier change is not merged.
    New {
        /// The SOPS file, such as deploy/gitops/testing/runtime-secret.enc.yaml.
        file: PathBuf,
        /// The git revision that is deployed. Default: origin/HEAD, else origin/main or origin/master.
        #[arg(long)]
        base: Option<String>,
        /// Push a previous root key that differs from the current one out of the file.
        #[arg(long)]
        drop_previous: bool,
    },
    /// Show the age of the root keys and whether the previous one may go. Needs no private key.
    Status {
        /// The SOPS file, such as deploy/gitops/testing/runtime-secret.enc.yaml.
        file: PathBuf,
        /// The git revision that is deployed. Default: origin/HEAD, else origin/main or origin/master.
        #[arg(long)]
        base: Option<String>,
        /// How many days the longest-lived database backup is kept.
        #[arg(long)]
        backup_retention_days: Option<u32>,
    },
}

#[derive(Debug, Args)]
pub struct ArchitectureCommand {
    /// Product root.
    #[arg(long, default_value = ".")]
    pub root: PathBuf,
    /// Output file, relative to the root.
    #[arg(long, default_value = crate::architecture::ARCHITECTURE_PATH)]
    pub out: String,
    /// Compare the file with a fresh render instead of writing it.
    #[arg(long)]
    pub check: bool,
}

#[derive(Debug, Args)]
pub struct EvidenceCommand {
    /// Release tag, such as v1.4.0; its GitHub release assets supply SBOM, VEX and provenance.
    #[arg(long)]
    pub release: String,
    /// Repository root.
    #[arg(long, default_value = ".")]
    pub root: PathBuf,
    /// Output directory for the archive and its signature. Default: `evidence` in the gate directory.
    #[arg(long)]
    pub out: Option<PathBuf>,
    /// GitHub repository as owner/name. Default: the one gh infers from the checkout.
    #[arg(long)]
    pub repo: Option<String>,
    /// Local directory with more SBOM, VEX or provenance files; repeatable.
    #[arg(long)]
    pub attestations: Vec<PathBuf>,
    /// Gate log directory that holds timings.txt. Default: .quality-gate when it has one, else .ci-gate.
    #[arg(long)]
    pub gate_dir: Option<PathBuf>,
    /// Directory of JSON policy reports.
    #[arg(long, default_value = ".ci-gate/policy-reports")]
    pub policy_reports: PathBuf,
    /// Directory of continuity records and their .sigstore.json signatures from restore drills.
    #[arg(long, default_value = ".ci-gate/platform-e2e/continuity")]
    pub restore_drills: PathBuf,
    /// cosign key reference used to sign the archive.
    #[arg(long, default_value = "env://COSIGN_PRIVATE_KEY")]
    pub key: String,
    /// Public half of the key; verifies the restore drill records and the archive.
    #[arg(long, default_value = "deploy/cosign.pub")]
    pub public_key: PathBuf,
    /// cosign signing config. Default: deploy/cosign-signing-config.json when it exists.
    #[arg(long)]
    pub signing_config: Option<PathBuf>,
    /// A category the archive may lack, recorded under `missing` in its manifest; repeatable.
    #[arg(long, value_enum)]
    pub allow_missing: Vec<crate::evidence::Kind>,
}

#[derive(Debug, Subcommand)]
pub enum ModelsCommand {
    /// Model-check every model under models/ (or the named ones) with the TLC version baukit pins;
    /// exits 1 on a wrong verdict and does nothing while models/ holds no model.
    Check {
        /// Models to check; default: every directory under models/ except lib and smoke.
        names: Vec<String>,
        /// The models/ directory.
        #[arg(long, default_value = "models")]
        models: PathBuf,
    },
    /// Merge the trace files of every process, split them per model and entity, and check each part
    /// against its trace spec; exits 1 when a file is rejected. Without --collect, check the
    /// golden traces in `models/<Name>/traces`.
    Trace {
        /// Directory the processes wrote their NDJSON trace files into (BAUKIT_TRACE_DIR).
        #[arg(long)]
        collect: Option<PathBuf>,
        /// The models/ directory with the trace specs.
        #[arg(long, default_value = "models")]
        models: PathBuf,
        /// Where the split files go; emptied first. Default: `<collect>.split` next to it.
        #[arg(long, requires = "collect")]
        out: Option<PathBuf>,
    },
    /// Run the paired tests `models/verify.toml` declares and check that every trace they write is a
    /// behavior of its model; also checks the event names and the golden traces. Exits 1 when a
    /// test fails, writes no trace line or writes a rejected one, and does nothing while models/
    /// holds no trace spec.
    Verify {
        /// The repository root.
        #[arg(long, default_value = ".")]
        root: PathBuf,
        /// Plant each declared mutant in a copy of the repository and exit 1 when the model still
        /// accepts the traces.
        #[arg(long)]
        mutants: bool,
    },
    /// Name every model, and every event of its trace spec, that no trace line under DIR has.
    /// Exits 1 on a gap that `[models]` in baukit-check.toml does not waive, 2 when it cannot run.
    Coverage {
        /// Directory a test run wrote its NDJSON trace files into (BAUKIT_TRACE_DIR).
        #[arg(value_name = "DIR")]
        traces: PathBuf,
        /// The repository root.
        #[arg(long, default_value = ".")]
        root: PathBuf,
    },
    /// List, per model and SMT check, the commits since its `Synced:` sha that touched the files it
    /// guards or emits trace events from. A report: it always exits 0 once the history is readable.
    Stale {
        /// The repository root.
        #[arg(long, default_value = ".")]
        root: PathBuf,
    },
}

#[derive(Debug, Subcommand)]
pub enum PolicyCommand {
    /// Render baukit-app with deploy/values.yaml, build each deploy/gitops overlay, then run the
    /// cluster policies and the bundle checks; exits 1 on findings, 2 on setup errors.
    Check(PolicyCheckCommand),
}

#[derive(Debug, Args)]
pub struct PolicyCheckCommand {
    /// Product root.
    #[arg(long, default_value = ".")]
    pub root: PathBuf,
    /// Baukit checkout whose deploy/chart/baukit-app renders the product. Default: `$BAUKIT_ROOT`.
    #[arg(long)]
    pub baukit_root: Option<PathBuf>,
    /// Check these live objects (multi-document YAML or a `kubectl get -o yaml` List) instead of
    /// the product's renders, one namespace at a time.
    #[arg(long)]
    pub resources: Option<PathBuf>,
}

#[derive(Debug, Subcommand)]
pub enum ReleaseCommand {
    /// Ask the registry for every digest the deploy/gitops overlays pin, and compare the baukit
    /// version label of each product image with the chart version; exits 1 on findings, 2 on setup
    /// errors. Needs helm, kustomize and docker buildx.
    Check(ReleaseCheckCommand),
}

#[derive(Debug, Args)]
pub struct ReleaseCheckCommand {
    /// Product root.
    #[arg(long, default_value = ".")]
    pub root: PathBuf,
    /// Baukit checkout whose deploy/chart/baukit-app renders the product. Default: `$BAUKIT_ROOT`.
    #[arg(long)]
    pub baukit_root: Option<PathBuf>,
    /// Check one directory under deploy/gitops, such as testing. Default: all of them.
    #[arg(long)]
    pub overlay: Option<String>,
    /// For hosted CI on a commit that is no release: print an unreachable registry, a missing pin
    /// and an image of another baukit version as notes. A digest the registry lacks still fails.
    #[arg(long)]
    pub between_releases: bool,
    /// Another address for a registry that the pins name, for example
    /// `registry.example.com=registry.example.com:8443` for a tunnel on another port. Repeat it for
    /// more registries.
    #[arg(long = "registry-address", value_name = "HOST=ADDRESS")]
    pub registry_addresses: Vec<RegistryAddress>,
}

#[derive(Debug, Subcommand)]
pub enum ComplianceCommand {
    /// Render compliance/oscal/component-definition.json (OSCAL 1.1.3) from the catalog.
    Oscal {
        /// Repository root that holds compliance/controls.toml.
        #[arg(long, default_value = ".")]
        root: PathBuf,
        /// Fail if the committed file differs from the render.
        #[arg(long)]
        check: bool,
    },
    /// Write the TOM document, the SOC 2 and ISO 27001 matrix, the ASVS checklist and OSCAL JSON,
    /// plus the record of processing, subprocessors and app store answers from data-inventory.toml.
    Render {
        /// Repository root; product controls in compliance/controls.toml join the baukit catalog.
        #[arg(long, default_value = ".")]
        root: PathBuf,
        /// Output directory. Default: compliance/generated under the root.
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Work with data-inventory.toml.
    Inventory {
        #[command(subcommand)]
        command: InventoryCommand,
    },
}

#[derive(Debug, Subcommand)]
pub enum InventoryCommand {
    /// Write data-inventory.toml listing every migrated table and column, unclassified, so
    /// `baukit check data-inventory` fails on each until it is filled in. Never overwrites.
    Init {
        /// Product root.
        #[arg(long, default_value = ".")]
        root: PathBuf,
    },
}

#[derive(Debug, Args)]
pub struct CheckCommand {
    #[arg(help = rules_help())]
    pub rules: Vec<String>,
    /// Repository root to check.
    #[arg(long, default_value = ".")]
    pub root: PathBuf,
    /// Also print hint-level pattern matches.
    #[arg(long)]
    pub verbose: bool,
    /// agent-docs: write the managed CLAUDE.md block and the AGENTS.md symlink.
    #[arg(long)]
    pub fix: bool,
    /// suppressions: lower the maxima in baukit-check.toml to the current counts. template-files: rewrite the hashes. security-txt: renew `Expires` in every `security.txt` in the repository, the backend and web copies alike.
    #[arg(long)]
    pub update: bool,
}

#[derive(Debug, Args)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "clap maps each on/off CLI flag to one bool field; NewCommand::components folds them into the typed Components set"
)]
pub struct NewCommand {
    /// Product name in lowercase kebab-case.
    pub name: String,
    /// Generate the Rust backend.
    #[arg(long)]
    pub backend: bool,
    /// Generate a durable PostgreSQL worker in the backend workspace.
    #[arg(long, requires = "backend")]
    pub worker: bool,
    /// Generate the Expo React Native application.
    #[arg(long)]
    pub mobile: bool,
    /// Generate the Vite React web application.
    #[arg(long)]
    pub web: bool,
    /// Build a PWA worker for the web app or Expo web export.
    #[arg(long)]
    pub pwa: bool,
    /// Generate an MCP server for the backend.
    #[arg(long, requires = "backend")]
    pub mcp: bool,
    /// Wire the platform receiver and entitlement cache into the backend.
    #[arg(long, requires = "backend")]
    pub platform: bool,
    /// Add an authentication capability.
    #[arg(long, value_enum)]
    pub auth: Option<AuthProvider>,
    /// Parent directory in which the product directory is created.
    #[arg(long, default_value = ".")]
    pub dir: PathBuf,
    /// Add missing files in a non-empty destination; modified files become conflicts.
    #[arg(long)]
    pub force: bool,
    /// Render directly into --dir, including an existing repository root.
    #[arg(long)]
    pub into_existing: bool,
    /// List the files the render would add or that differ from it, and write nothing.
    #[arg(long)]
    pub dry_run: bool,
    /// Skip network-backed Cargo/pnpm lockfile resolution.
    #[arg(long)]
    pub skip_lockfiles: bool,
    /// Use Baukit crates and packages from a local checkout's rust/ workspace.
    #[arg(long)]
    pub baukit_path: Option<PathBuf>,
    /// Add N to generated local service ports.
    #[arg(long, default_value_t = 0)]
    pub port_offset: u32,
    /// Select the generated CI and local quality-gate profile.
    #[arg(long, value_enum, default_value_t = QualityProfile::Standard)]
    pub quality: QualityProfile,
}

impl NewCommand {
    #[must_use]
    pub fn components(&self) -> Components {
        [
            (Component::Backend, self.backend),
            (Component::Worker, self.worker),
            (Component::Mobile, self.mobile),
            (Component::Web, self.web),
            (Component::Pwa, self.pwa),
            (Component::Mcp, self.mcp),
            (Component::Platform, self.platform),
        ]
        .into_iter()
        .filter_map(|(component, enabled)| enabled.then_some(component))
        .collect()
    }
}

#[derive(Debug, Subcommand)]
pub enum GenerateCommand {
    /// Render the backend Dockerfile and the web Dockerfile with its .dockerignore from baukit.toml.
    Dockerfile {
        /// Fail if a committed file differs from the render.
        #[arg(long)]
        check: bool,
    },
    /// Generate TypeScript declarations from the committed OpenAPI schema.
    OpenapiClient,
    /// Render the Rust flag constants, TypeScript flag types and flagd flag file from flags.toml.
    Flags {
        /// Fail if a committed file differs from the render.
        #[arg(long)]
        check: bool,
    },
    /// Add the deploy/gitops overlays and the release and promote workflows that are missing.
    Gitops,
    /// Add models/README.md and compliance/controls.toml when they are missing.
    Scaffolds,
    /// Print the minimumReleaseAgeExclude entries a fresh @baukit/* re-pin needs, transitive packages included.
    ReleaseAgeExcludes,
}
