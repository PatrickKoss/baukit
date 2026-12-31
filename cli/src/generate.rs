mod dependencies;
pub mod flags;
mod gitops;
mod manifest_source;
mod render;
mod skills;
mod template_files;

pub use flags::generate_flags;
pub use gitops::{generate_gitops, generate_scaffolds};
pub(crate) use skills::shipped_skills;
pub use skills::{SKILL_ROOTS, UNRENDERED_SKILL_DIRS, rendered_skills};
pub(crate) use template_files::{render_template_owned, render_template_owned_at};

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, anyhow, bail};

use crate::{
    LAST_TEMPLATE_MIGRATION_VERSION, MAX_APPLICATION_NAME_LEN, PLATFORM_MIGRATION_PATH,
    REMOTE_MCP_CLIENT_SCOPES, TEMPLATE_VERSION,
    check::TEMPLATE_FILES_MANIFEST,
    components::Components,
    doctor_auth::clerk_scheme_conflict,
    doctor_layout, gate_settings,
    generate::dependencies::dependency_context,
    generate::render::{
        AuthContext, CiEnvEntry, DeclaredPorts, GitopsContext, RENDERED_SYMLINKS, TemplateContext,
        product_description, render_product,
    },
    manifest::{AuthProvider, Manifest, QualityProfile, ReleasedBy},
    openapi_client::{command_exists, run_checked},
    ports::{self, PortConfiguration},
    security_txt::{CivilDate, differs_only_in_expiry, expires_value},
};

#[derive(Clone, Debug)]
pub struct NewOptions {
    pub name: String,
    pub directory: PathBuf,
    pub components: Components,
    pub auth: Option<AuthProvider>,
    pub force: bool,
    pub into_existing: bool,
    pub resolve_lockfiles: bool,
    pub baukit_path: Option<PathBuf>,
    pub port_offset: u32,
    pub quality: QualityProfile,
    /// The date `security.txt` counts its `Expires` from; `None` reads the system clock.
    pub issued_on: Option<CivilDate>,
}

/// Generates a product from the templates and returns its root directory.
///
/// # Errors
///
/// Fails for an invalid product name or an inconsistent component selection, when
/// an existing `baukit.toml` does not parse, when the destination already holds
/// output it may not overwrite, or when rendering or writing a file fails.
pub fn generate_new(options: &NewOptions) -> Result<PathBuf> {
    validate_name(&options.name)?;
    validate_component_selection(options)?;
    let destination = if options.into_existing {
        options.directory.clone()
    } else {
        options.directory.join(&options.name)
    };
    ensure_destination_accepts_output(&destination, options)?;
    let rendered = render_for_destination(options, &destination)?;
    write_rendered(&destination, rendered)?;

    if options.resolve_lockfiles {
        resolve_lockfiles(&destination, options)?;
    }

    Ok(destination)
}

/// Lists what `baukit new --into-existing` or `--force` would do in the destination, without writing.
///
/// Each line is `add PATH` for a file the destination lacks or `differs PATH` for one whose
/// content differs from the render. Identical files are left out.
///
/// # Errors
///
/// Fails like [`generate_new`] when the options are invalid, the manifest does not parse or a
/// file cannot be read.
pub fn plan_new(options: &NewOptions) -> Result<Vec<String>> {
    validate_name(&options.name)?;
    validate_component_selection(options)?;
    let destination = if options.into_existing {
        options.directory.clone()
    } else {
        options.directory.join(&options.name)
    };
    let rendered = render_for_destination(options, &destination)?;
    let mut plan = Vec::new();
    for (relative, bytes) in rendered {
        if relative == Path::new(TEMPLATE_FILES_MANIFEST) {
            continue;
        }
        let output = destination.join(&relative);
        if !output.exists() {
            plan.push(format!("add {}", relative.display()));
            continue;
        }
        let existing = fs::read(&output)
            .with_context(|| format!("could not read existing file {}", output.display()))?;
        if existing != bytes {
            plan.push(format!("differs {}", relative.display()));
        }
    }
    Ok(plan)
}

/// Renders what `baukit new` would write into `destination`, honoring an existing `baukit.toml` there.
fn render_for_destination(
    options: &NewOptions,
    destination: &Path,
) -> Result<render::RenderedFiles> {
    render_for_destination_at(options, destination, TEMPLATE_VERSION)
}

/// Renders like [`render_for_destination`], with `template_version` in place of the CLI's own.
fn render_for_destination_at(
    options: &NewOptions,
    destination: &Path,
    template_version: &str,
) -> Result<render::RenderedFiles> {
    let (ports, existing_manifest) = ports::generation_ports(destination, options.port_offset)?;
    let manifest = existing_manifest
        .as_deref()
        .map(toml::from_str::<Manifest>)
        .transpose()?;
    let platform_migration = resolve_platform_migration(destination, manifest.as_ref(), options)?;
    let context = template_context(
        options,
        &ports,
        manifest.as_ref(),
        platform_migration,
        template_version,
    )?;
    let mut rendered = render_product(&context, options)?;
    if let Some(source) = existing_manifest {
        let source = if options.baukit_path.is_some() {
            with_baukit_dependency(&source, &context.baukit_manifest)
        } else {
            source
        };
        rendered.insert(PathBuf::from("baukit.toml"), source.into_bytes());
    }
    Ok(rendered)
}

const MANIFEST_FILE: &str = "baukit.toml";
const BAUKIT_DEPENDENCY_TABLE: &str = "[dependencies.baukit]";

/// `manifest` with the body of its `[dependencies.baukit]` table replaced by `dependency`.
/// A manifest without that table is returned unchanged.
fn with_baukit_dependency(manifest: &str, dependency: &str) -> String {
    let mut output = String::with_capacity(manifest.len());
    let mut in_table = false;
    for line in manifest.split_inclusive('\n') {
        let header = line.trim();
        if in_table && header.starts_with('[') {
            in_table = false;
        }
        if in_table {
            continue;
        }
        output.push_str(line);
        if header == BAUKIT_DEPENDENCY_TABLE {
            in_table = true;
            if !line.ends_with('\n') {
                output.push('\n');
            }
            output.push_str(dependency.trim_end());
            output.push_str("\n\n");
        }
    }
    output
}

fn validate_component_selection(options: &NewOptions) -> Result<()> {
    let components = options.components;
    if components.worker() && !components.backend() {
        bail!("--worker requires --backend because it is generated in the backend workspace");
    }
    if components.pwa() && !components.mobile() && !components.web() {
        bail!("--pwa requires --mobile or --web to serve the worker");
    }
    if components.platform() && !components.backend() {
        bail!("--platform requires --backend because the receiver uses PostgreSQL");
    }
    validate_mcp_options(options)?;
    if let Some(conflict) = clerk_scheme_conflict(&options.name, components, options.auth) {
        bail!(
            "{conflict}; the scheme is the product name, so choose another name, such as `{}-app`",
            options.name
        );
    }
    if !components.backend() && !components.mobile() && !components.web() {
        bail!("select at least one capability: --backend, --mobile, or --web");
    }
    Ok(())
}

fn resolve_platform_migration(
    destination: &Path,
    manifest: Option<&Manifest>,
    options: &NewOptions,
) -> Result<String> {
    if !options.components.platform() {
        return Ok(PLATFORM_MIGRATION_PATH.to_owned());
    }
    let platform_migration = platform_migration_path(destination, manifest)?;
    doctor_layout::product_path(destination, &platform_migration)?;
    if Path::new(&platform_migration)
        .extension()
        .is_none_or(|extension| extension != "sql")
    {
        bail!("platform.migration must name a forward SQL migration");
    }
    Ok(platform_migration)
}

fn ensure_destination_accepts_output(destination: &Path, options: &NewOptions) -> Result<()> {
    let non_empty = destination.exists()
        && fs::read_dir(destination)
            .with_context(|| format!("could not inspect {}", destination.display()))?
            .next()
            .transpose()?
            .is_some();
    if non_empty && !options.force && !options.into_existing {
        bail!(
            "destination {} is not empty; choose an empty directory or pass --force to add only non-conflicting files",
            destination.display()
        );
    }
    Ok(())
}

fn ci_env_entries(ci: &gate_settings::CiSettings) -> Result<Vec<CiEnvEntry>> {
    ci.env
        .iter()
        .map(|(name, value)| {
            Ok(CiEnvEntry {
                name: name.clone(),
                value: serde_json::to_string(value)?,
            })
        })
        .collect()
}

fn template_context(
    options: &NewOptions,
    ports: &PortConfiguration,
    manifest: Option<&Manifest>,
    platform_migration: String,
    template_version: &str,
) -> Result<TemplateContext> {
    let dependency = dependency_context(options)?;
    let auth_manifest = manifest
        .map(|manifest| manifest.auth.clone())
        .unwrap_or_default();
    let ci = manifest
        .map(|manifest| manifest.quality.ci.clone())
        .unwrap_or_default();
    Ok(TemplateContext {
        app_name: options.name.clone(),
        app_crate: options.name.replace('-', "_"),
        app_env: options.name.replace('-', "_").to_ascii_uppercase(),
        template_version: template_version.to_owned(),
        baukit_dependencies: dependency.cargo,
        baukit_web_typescript_dependencies: dependency.web_typescript,
        baukit_web_typescript_dev_dependencies: dependency.web_dev_typescript,
        baukit_mobile_typescript_dependencies: dependency.mobile_typescript,
        baukit_mobile_typescript_dev_dependencies: dependency.mobile_dev_typescript,
        baukit_pnpm_overrides: dependency.pnpm_overrides,
        baukit_manifest: dependency.manifest,
        baukit_dependency_description: dependency.description,
        baukit_typescript_dependency_description: dependency.typescript_description,
        product_description: product_description(options),
        components: options.components,
        platform_migration,
        remote_mcp_client_scopes: REMOTE_MCP_CLIENT_SCOPES,
        auth: AuthContext(options.auth),
        quality_strict: options.quality == QualityProfile::Strict,
        ci_timeout_minutes: ci
            .timeout_minutes
            .unwrap_or(gate_settings::DEFAULT_CI_TIMEOUT_MINUTES),
        ci_env: ci_env_entries(&ci)?,
        login_theme: auth_manifest.resolved_login_theme()?.to_owned(),
        mobile_client_id: auth_manifest.resolved_mobile_client_id(&options.name)?,
        mobile_redirect_path: auth_manifest.resolved_mobile_redirect_path()?.to_owned(),
        open_registration: auth_manifest.resolved_open_registration(options.auth)?,
        port_offset: ports.offset,
        postgres_host_port: ports.postgres,
        api_host_port: ports.api,
        ops_host_port: ports.ops,
        keycloak_host_port: ports.keycloak,
        redis_host_port: ports.redis,
        web_port: ports.web.unwrap_or(ports::WEB_PORT),
        web_preview_port: ports.web_preview.unwrap_or(ports::WEB_PREVIEW_PORT),
        web_origin_ports: ports.web_origin_ports(),
        metro_port: ports.metro,
        local_callback_port: ports.local_callback_port(),
        declared_ports: DeclaredPorts {
            dev: ports.web.is_some() || ports.web_preview.is_some() || ports.metro.is_some(),
            web_preview: ports.web_preview.is_some(),
            service: ports.service_ports_declared,
        },
        api_container_port: ports.api_container,
        ops_container_port: ports.ops_container,
        qa_ports: ports.qa_ports()?,
        gitops: gitops_context(options, manifest)?,
        postgres_owner_create_role: manifest
            .is_some_and(|manifest| manifest.postgres.owner_create_role),
        security_txt_expires: expires_value(options.issued_on.map_or_else(CivilDate::today, Ok)?),
    })
}

const GHCR_HOST: &str = "ghcr.io";

fn gitops_context(options: &NewOptions, manifest: Option<&Manifest>) -> Result<GitopsContext> {
    let gitops = manifest
        .and_then(|manifest| manifest.gitops.clone())
        .unwrap_or_default();
    gitops.validate()?;
    Ok(GitopsContext {
        identity_url: gitops.resolved_identity_url(),
        ghcr_pull_secret: gitops.pull_registry().split('/').next() == Some(GHCR_HOST),
        pull_registry: gitops.pull_registry().to_owned(),
        realm: gitops.realm.unwrap_or_else(|| options.name.clone()),
        external_release: gitops.released_by == ReleasedBy::External,
        domain: gitops.domain,
        registry: gitops.registry,
        lab_registry: gitops.lab_registry.unwrap_or_default(),
    })
}

/// Writes new files and reports existing files whose content differs as conflicts. The
/// template-files manifest is derived from the other files, and `baukit.toml` from the existing
/// one, so both are always rewritten. A `security.txt` keeps its own expiry date.
fn write_rendered(destination: &Path, rendered: BTreeMap<PathBuf, Vec<u8>>) -> Result<()> {
    let mut conflicts = Vec::new();
    fs::create_dir_all(destination)
        .with_context(|| format!("could not create {}", destination.display()))?;
    for (relative, bytes) in rendered {
        let output = destination.join(&relative);
        let derived =
            relative == Path::new(TEMPLATE_FILES_MANIFEST) || relative == Path::new(MANIFEST_FILE);
        if output.exists() && !derived {
            let existing = fs::read(&output)
                .with_context(|| format!("could not read existing file {}", output.display()))?;
            if existing != bytes && !differs_only_in_expiry(&relative, &existing, &bytes) {
                conflicts.push(output.strip_prefix(destination)?.to_path_buf());
            }
            continue;
        }
        if let Some(parent) = output.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&output, bytes)
            .with_context(|| format!("could not write {}", output.display()))?;
    }
    for (link, target) in RENDERED_SYMLINKS {
        if !write_symlink(destination, Path::new(link), Path::new(target))? {
            conflicts.push(PathBuf::from(link));
        }
    }
    if conflicts.is_empty() {
        return Ok(());
    }
    conflicts.sort();
    let mut report = String::from(
        "baukit generation conflicts\n\nThe following existing files differ from the template and were not overwritten:\n",
    );
    for conflict in &conflicts {
        report.push_str("- ");
        report.push_str(&conflict.display().to_string());
        report.push('\n');
    }
    let conflict_path = available_conflict_path(destination)?;
    fs::write(&conflict_path, report)?;
    bail!(
        "generation found {} conflict(s); no modified file was overwritten. See {}",
        conflicts.len(),
        conflict_path.display()
    )
}

/// Creates `link` pointing at `target`; returns false when a different file already holds the path.
fn write_symlink(destination: &Path, link: &Path, target: &Path) -> Result<bool> {
    let output = destination.join(link);
    match fs::symlink_metadata(&output) {
        Ok(metadata) => Ok(metadata.file_type().is_symlink() && fs::read_link(&output)? == target),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            create_symlink(target, &output)?;
            Ok(true)
        }
        Err(error) => Err(error).with_context(|| format!("could not inspect {}", output.display())),
    }
}

#[cfg(unix)]
fn create_symlink(target: &Path, output: &Path) -> Result<()> {
    std::os::unix::fs::symlink(target, output)
        .with_context(|| format!("could not create symlink {}", output.display()))
}

#[cfg(not(unix))]
fn create_symlink(_target: &Path, output: &Path) -> Result<()> {
    bail!(
        "creating the symlink {} needs a Unix host",
        output.display()
    )
}

pub(crate) fn resolve_lockfiles(destination: &Path, options: &NewOptions) -> Result<()> {
    if options.components.backend() && !destination.join("backend/Cargo.lock").is_file() {
        run_checked(
            Command::new("cargo").current_dir(destination).args([
                "generate-lockfile",
                "--manifest-path",
                "backend/Cargo.toml",
            ]),
            "Cargo lockfile generation",
        )?;
    }

    for capability in [
        (options.components.web(), "web"),
        (options.components.mobile(), "mobile"),
    ]
    .into_iter()
    .filter_map(|(enabled, name)| enabled.then_some(name))
    {
        if destination
            .join(capability)
            .join("pnpm-lock.yaml")
            .is_file()
        {
            continue;
        }
        if !command_exists("corepack") {
            bail!(
                "generated source files, but {capability}/pnpm-lock.yaml needs current Node.js LTS with corepack; install Node.js, then run `sh scripts/lockfiles.sh`"
            );
        }
        run_checked(
            Command::new("corepack")
                .current_dir(destination.join(capability))
                .args(["pnpm", "install", "--lockfile-only", "--ignore-scripts"]),
            &format!("{capability} pnpm lockfile generation"),
        )?;
    }
    Ok(())
}

pub(crate) fn available_conflict_path(destination: &Path) -> Result<PathBuf> {
    for index in 0..100 {
        let name = if index == 0 {
            "baukit-conflicts.txt".to_owned()
        } else {
            format!("baukit-conflicts.{index}.txt")
        };
        let path = destination.join(name);
        if !path.exists() {
            return Ok(path);
        }
    }
    bail!(
        "could not write a conflict report in {}; baukit-conflicts.txt through baukit-conflicts.99.txt already exist",
        destination.display()
    )
}

pub(crate) fn platform_migration_path(
    destination: &Path,
    manifest: Option<&Manifest>,
) -> Result<String> {
    if let Some(platform) = manifest.and_then(|manifest| manifest.platform.as_ref()) {
        return Ok(platform.migration.clone());
    }
    let directory = manifest
        .and_then(|manifest| manifest.doctor.migrations.as_deref())
        .unwrap_or("backend/migrations");
    let path = doctor_layout::product_path(destination, directory)?;
    let mut version = LAST_TEMPLATE_MIGRATION_VERSION;
    if path.exists() {
        for entry in fs::read_dir(&path)? {
            let entry = entry?;
            let path = entry.path();
            if !path.is_file() || path.extension().is_none_or(|extension| extension != "sql") {
                continue;
            }
            if let Some(number) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.split('_').next())
                .and_then(|prefix| prefix.parse::<u64>().ok())
            {
                version = version.max(number);
            }
        }
    }
    let next = version
        .checked_add(1)
        .ok_or_else(|| anyhow!("no platform migration number remains after {version}"))?;
    Ok(format!("{directory}/{next:04}_platform.sql"))
}

pub(crate) fn validate_mcp_options(options: &NewOptions) -> Result<()> {
    if !options.components.mcp() {
        return Ok(());
    }
    if !options.components.backend() {
        bail!("--mcp requires --backend because the Rust server runs in the backend workspace");
    }
    if options.auth.is_none() {
        bail!("--mcp requires --auth oidc, clerk, or workos");
    }
    Ok(())
}

pub(crate) fn validate_name(name: &str) -> Result<()> {
    if name.len() > MAX_APPLICATION_NAME_LEN {
        bail!(
            "invalid application name `{name}`; maximum length is {MAX_APPLICATION_NAME_LEN} ASCII characters because generated Kubernetes Service names append `-baukit-app-worker-ops` and must fit the 63-character limit"
        );
    }
    let valid = !name.is_empty()
        && name.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && name
            .as_bytes()
            .last()
            .is_some_and(u8::is_ascii_alphanumeric)
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        && !name.contains("--");
    if valid {
        Ok(())
    } else {
        bail!(
            "invalid application name `{name}`; use 1-{MAX_APPLICATION_NAME_LEN} lowercase ASCII letters, digits, and single hyphens, starting with a letter"
        )
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path};

    use super::with_baukit_dependency;
    use crate::{LAST_TEMPLATE_MIGRATION_VERSION, PLATFORM_MIGRATION_PATH};

    #[test]
    fn only_the_baukit_dependency_table_is_replaced() {
        let manifest = "a = 1\n\n[dependencies.baukit]\nsource = \"registry\"\nversion = \"1\"\n\n[openapi]\nschema = \"x\"\n";
        assert_eq!(
            with_baukit_dependency(manifest, "source = \"path\"\npath = \"/b\""),
            "a = 1\n\n[dependencies.baukit]\nsource = \"path\"\npath = \"/b\"\n\n[openapi]\nschema = \"x\"\n"
        );
        assert_eq!(with_baukit_dependency("a = 1\n", "x"), "a = 1\n");
    }

    fn migration_versions(directory: &Path, versions: &mut Vec<u64>) -> anyhow::Result<()> {
        for entry in fs::read_dir(directory)? {
            let path = entry?.path();
            if path.is_dir() {
                migration_versions(&path, versions)?;
                continue;
            }
            let in_migrations = path
                .parent()
                .is_some_and(|parent| parent.ends_with("backend/migrations"));
            let version = path
                .file_name()
                .and_then(|name| name.to_str())
                .filter(|name| name.ends_with(".sql"))
                .and_then(|name| name.split('_').next())
                .and_then(|prefix| prefix.parse::<u64>().ok());
            if let (true, Some(version)) = (in_migrations, version) {
                versions.push(version);
            }
        }
        Ok(())
    }

    #[test]
    fn platform_migration_follows_every_template_migration() -> anyhow::Result<()> {
        let templates = Path::new(env!("CARGO_MANIFEST_DIR")).join("../templates");
        let mut versions = Vec::new();
        migration_versions(&templates, &mut versions)?;
        assert_eq!(
            versions.iter().max().copied(),
            Some(LAST_TEMPLATE_MIGRATION_VERSION)
        );
        let platform = format!(
            "backend/migrations/{:04}_platform.sql",
            LAST_TEMPLATE_MIGRATION_VERSION + 1
        );
        assert_eq!(PLATFORM_MIGRATION_PATH, platform);
        Ok(())
    }
}
