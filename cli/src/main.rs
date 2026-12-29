use std::{
    env,
    path::{Path, PathBuf},
    process::ExitCode,
};

use anyhow::Result;
use baukit_cli::{
    NewOptions, architecture,
    check::{CheckOptions, CheckRequest, GitHistory, model_drift, run_check},
    cli::{
        CheckCommand, Cli, Commands, ComplianceCommand, EvidenceCommand, GenerateCommand,
        InventoryCommand, ModelsCommand, NewCommand, PlatformArchitectureCommand, PlatformCommand,
        PolicyCheckCommand, PolicyCommand, ReleaseCheckCommand, ReleaseCommand,
    },
    compliance::{inventory::init as init_inventory, render as render_compliance, write_oscal},
    doctor,
    evidence::{CosignSigner, EvidenceRequest, GhReleaseAssets},
    generate_dockerfile, generate_flags, generate_gitops, generate_new, generate_openapi_client,
    generate_scaffolds,
    models::{
        CollectRequest, CoverageRequest, ModelCheckRequest, TlcSource, VerifyRequest,
        check as check_models, check_golden, collect, coverage, verify,
    },
    plan_new,
    platform::{
        architecture::{self as platform_map, MapRequest, Mode},
        observe::{ObserveRequest, observe},
        render::ChartAccess,
    },
    policy::{PolicyCheckRequest, ProcessTools, run_policy_check},
    release_age_excludes,
    release_check::{Moment, ReleaseCheckRequest, check_release},
    tools::CurlFetch,
};
use clap::Parser;

const CHECK_FINDINGS_EXIT: u8 = 1;
const CHECK_USAGE_EXIT: u8 = 2;

fn main() -> ExitCode {
    match Cli::parse().command {
        Commands::Check(command) => check(&command),
        Commands::New(command) => report(new_product(command)),
        Commands::Doctor => report(doctor_report()),
        Commands::Generate { command } => report(generate(&command)),
        Commands::Policy {
            command: PolicyCommand::Check(command),
        } => policy_check(&command),
        Commands::Release {
            command: ReleaseCommand::Check(command),
        } => release_check(command),
        Commands::Compliance {
            command: ComplianceCommand::Oscal { root, check },
        } => report(write_oscal(&root, check).map(|line| vec![line])),
        Commands::Compliance {
            command: ComplianceCommand::Render { root, out },
        } => report(render_compliance(&root, out.as_deref())),
        Commands::Compliance {
            command:
                ComplianceCommand::Inventory {
                    command: InventoryCommand::Init { root },
                },
        } => report(init_inventory(&root).map(|line| vec![line])),
        Commands::Evidence(command) => report(evidence(command)),
        Commands::Models {
            command: ModelsCommand::Check { names, models },
        } => models_check(names, models),
        Commands::Models {
            command:
                ModelsCommand::Trace {
                    collect: dir,
                    models,
                    out,
                },
        } => models_trace(dir, models, out),
        Commands::Models {
            command: ModelsCommand::Verify { root, mutants },
        } => models_verify(root, mutants),
        Commands::Models {
            command: ModelsCommand::Coverage { traces, root },
        } => findings_report(
            coverage(&CoverageRequest { root, traces }).map(|report| (report.lines, report.failed)),
        ),
        Commands::Models {
            command: ModelsCommand::Stale { root },
        } => report(model_drift(&root, &GitHistory { root: &root })),
        Commands::Keys { command } => report(baukit_cli::keys::run(&command)),
        Commands::Observe(command) => report(baukit_cli::observe::run(&command)),
        Commands::Architecture(command) => findings_report(architecture::run(
            &command.root,
            &command.out,
            command.check,
        )),
        Commands::Platform {
            command: PlatformCommand::Architecture(command),
        } => findings_report(platform_architecture(command)),
        Commands::Platform {
            command: PlatformCommand::Observe(command),
        } => report(observe(
            &ObserveRequest {
                root: command.root,
                kubeconfig: command.kubeconfig,
                destinations_rule: command.destinations_rule,
            },
            &ProcessTools,
        )),
    }
}

fn platform_architecture(command: PlatformArchitectureCommand) -> Result<(Vec<String>, bool)> {
    let mode = match (command.check, command.update) {
        (true, _) => Mode::Check,
        (false, true) => Mode::Update,
        (false, false) => Mode::Write,
    };
    let request = MapRequest {
        root: command.root,
        cluster: command.cluster,
        checkouts: command.checkouts,
        chart_cache: command.chart_cache,
        charts: command.charts.unwrap_or(match mode {
            Mode::Check => ChartAccess::Cached,
            Mode::Write | Mode::Update => ChartAccess::Fetch,
        }),
        mode,
    };
    let map = platform_map::draw(&request, &ProcessTools)?;
    let (mut lines, failed) = platform_map::run(&map, &request.root, mode)?;
    if let Some(out) = command.png {
        lines.extend(platform_map::export_pictures(
            &map.page,
            &out,
            &tools_dir(&request.root),
            &ProcessTools,
            &CurlFetch,
        )?);
    }
    Ok((lines, failed))
}

/// Baukit's gate logs to `.ci-gate`, a product's to `.quality-gate`.
fn default_gate_dir(root: &Path) -> PathBuf {
    let product = Path::new(".quality-gate");
    if root.join(product).join("timings.txt").is_file() {
        product.to_path_buf()
    } else {
        PathBuf::from(".ci-gate")
    }
}

fn evidence(command: EvidenceCommand) -> Result<Vec<String>> {
    let root = command.root;
    let default_config = root.join("deploy/cosign-signing-config.json");
    let signer = CosignSigner {
        key: command.key,
        public_key: root.join(command.public_key),
        signing_config: command
            .signing_config
            .map(|config| root.join(config))
            .or_else(|| default_config.is_file().then_some(default_config)),
    };
    let gate_dir = command.gate_dir.unwrap_or_else(|| default_gate_dir(&root));
    let out = command.out.unwrap_or_else(|| gate_dir.join("evidence"));
    let request = EvidenceRequest {
        out: root.join(out),
        release: command.release,
        attestations: command.attestations,
        gate_dir,
        policy_reports: command.policy_reports,
        restore_drills: command.restore_drills,
        allow_missing: command.allow_missing,
        root,
    };
    let assets = GhReleaseAssets {
        repository: command.repo,
    };
    baukit_cli::evidence::collect(&request, &assets, &signer).map(|report| report.lines)
}

/// `$BAUKIT_TOOLS_DIR`, else `.tools` below `root`.
fn tools_dir(root: &Path) -> PathBuf {
    env::var_os("BAUKIT_TOOLS_DIR").map_or_else(|| root.join(".tools"), PathBuf::from)
}

fn beside_models(models: &Path) -> PathBuf {
    tools_dir(models.parent().unwrap_or_else(|| Path::new(".")))
}

fn models_check(names: Vec<String>, models: PathBuf) -> ExitCode {
    let tlc = TlcSource {
        tools: &beside_models(&models),
        fetch: &CurlFetch,
    };
    findings_report(
        check_models(&ModelCheckRequest { models, names }, &tlc)
            .map(|report| (report.lines, report.failed)),
    )
}

fn models_trace(dir: Option<PathBuf>, models: PathBuf, out: Option<PathBuf>) -> ExitCode {
    let tlc = TlcSource {
        tools: &beside_models(&models),
        fetch: &CurlFetch,
    };
    let report = match dir {
        None => check_golden(&models, &tlc),
        Some(dir) => {
            let out = out.unwrap_or_else(|| {
                let mut name = dir.as_os_str().to_owned();
                name.push(".split");
                PathBuf::from(name)
            });
            collect(&CollectRequest { dir, models, out }, &tlc)
        }
    };
    findings_report(report.map(|report| (report.lines, report.failed)))
}

fn models_verify(root: PathBuf, mutants: bool) -> ExitCode {
    let tlc = TlcSource {
        tools: &tools_dir(&root),
        fetch: &CurlFetch,
    };
    findings_report(
        verify(&VerifyRequest { root, mutants }, &tlc).map(|report| (report.lines, report.failed)),
    )
}

fn policy_check(command: &PolicyCheckCommand) -> ExitCode {
    let request = PolicyCheckRequest {
        root: command.root.clone(),
        baukit_root: command.baukit_root.clone().or_else(baukit_root),
        resources: command.resources.clone(),
    };
    findings_report(
        run_policy_check(&request, &ProcessTools).map(|report| (report.lines, report.failed)),
    )
}

fn baukit_root() -> Option<PathBuf> {
    env::var_os("BAUKIT_ROOT").map(PathBuf::from)
}

fn release_check(command: ReleaseCheckCommand) -> ExitCode {
    let request = ReleaseCheckRequest {
        root: command.root,
        baukit_root: command.baukit_root.or_else(baukit_root),
        overlay: command.overlay,
        moment: if command.between_releases {
            Moment::BetweenReleases
        } else {
            Moment::Release
        },
        registry_addresses: command.registry_addresses,
    };
    findings_report(check_release(&request, &ProcessTools))
}

fn check(command: &CheckCommand) -> ExitCode {
    let request = CheckRequest {
        root: command.root.clone(),
        rules: command.rules.clone(),
        options: CheckOptions {
            verbose: command.verbose,
            fix: command.fix,
            update: command.update,
        },
    };
    findings_report(run_check(&request).map(|report| (report.lines, report.failed)))
}

#[expect(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "CLI user output: the check commands print findings and map them to their exit codes"
)]
fn findings_report(outcome: Result<(Vec<String>, bool)>) -> ExitCode {
    match outcome {
        Ok((lines, failed)) => {
            for line in &lines {
                println!("{line}");
            }
            if failed {
                ExitCode::from(CHECK_FINDINGS_EXIT)
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(error) => {
            eprintln!("error: {error:#}");
            ExitCode::from(CHECK_USAGE_EXIT)
        }
    }
}

#[expect(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "CLI user output: the single place the binary writes to the terminal"
)]
fn report(outcome: Result<Vec<String>>) -> ExitCode {
    match outcome {
        Ok(lines) => {
            for line in lines {
                println!("{line}");
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("error: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn generate(command: &GenerateCommand) -> Result<Vec<String>> {
    match *command {
        GenerateCommand::Dockerfile { check } => {
            let paths = generate_dockerfile(&env::current_dir()?, check)?;
            let verb = if check { "checked" } else { "generated" };
            Ok(paths
                .iter()
                .map(|path| format!("{verb} {}", path.display()))
                .collect())
        }
        GenerateCommand::Flags { check } => {
            let paths = generate_flags(&env::current_dir()?, check)?;
            let verb = if check { "checked" } else { "generated" };
            Ok(paths
                .iter()
                .map(|path| format!("{verb} {}", path.display()))
                .collect())
        }
        GenerateCommand::Gitops => generate_gitops(&env::current_dir()?),
        GenerateCommand::Scaffolds => generate_scaffolds(&env::current_dir()?),
        GenerateCommand::ReleaseAgeExcludes => release_age_excludes(&env::current_dir()?),
        GenerateCommand::OpenapiClient => {
            generate_openapi_client(&env::current_dir()?)?;
            Ok(vec![
                "generated TypeScript declarations from the committed OpenAPI schema".to_owned(),
            ])
        }
    }
}

fn new_product(command: NewCommand) -> Result<Vec<String>> {
    let components = command.components();
    let options = NewOptions {
        name: command.name,
        directory: command.dir,
        components,
        auth: command.auth,
        force: command.force,
        into_existing: command.into_existing,
        resolve_lockfiles: !command.skip_lockfiles,
        baukit_path: command.baukit_path,
        port_offset: command.port_offset,
        quality: command.quality,
        issued_on: None,
    };
    if command.dry_run {
        return plan_new(&options);
    }
    let destination = generate_new(&options)?;
    Ok(vec![format!("generated {}", destination.display())])
}

fn doctor_report() -> Result<Vec<String>> {
    let mut lines = doctor(&env::current_dir()?)?
        .into_iter()
        .map(|result| {
            if result.starts_with("note: ") {
                result
            } else {
                format!("ok: {result}")
            }
        })
        .collect::<Vec<_>>();
    lines.push("doctor: product is healthy".to_owned());
    Ok(lines)
}
