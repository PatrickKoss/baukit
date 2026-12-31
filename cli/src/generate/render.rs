use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, anyhow, bail};
use include_dir::Dir;
use minijinja::{Environment, UndefinedBehavior, context};
use serde::{Serialize, Serializer, ser::SerializeMap};

use crate::{
    BACKEND_TEMPLATE, COMMON_TEMPLATE, MCP_REMOTE_TEMPLATE, MOBILE_TEMPLATE, PLATFORM_TEMPLATE,
    WEB_TEMPLATE, WORKER_TEMPLATE,
    architecture::{self, ARCHITECTURE_PATH, RenderedTree},
    components::Components,
    dockerfile::{
        WEB_DOCKERFILE_TEMPLATE, WEB_DOCKERIGNORE_TEMPLATE, render_dockerfile, render_web_image,
    },
    generate::NewOptions,
    generate::gitops::remove_release_files,
    generate::manifest_source::render_manifest,
    generate::skills::add_agent_skills,
    generate::template_files::add_template_files_manifest,
    manifest::AuthProvider,
    manifest::Manifest,
    security_txt::api_canonicals,
};

/// Template variables for the selected auth provider.
#[derive(Debug)]
pub(crate) struct AuthContext(pub(crate) Option<AuthProvider>);

impl AuthContext {
    pub(crate) const fn enabled(&self) -> bool {
        self.0.is_some()
    }

    pub(crate) fn is(&self, provider: AuthProvider) -> bool {
        self.0 == Some(provider)
    }

    const fn provider_name(&self) -> &'static str {
        match self.0 {
            Some(AuthProvider::Oidc) => "oidc",
            Some(AuthProvider::Clerk) => "clerk",
            Some(AuthProvider::Workos) => "workos",
            None => "",
        }
    }
}

impl Serialize for AuthContext {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(5))?;
        map.serialize_entry("auth_enabled", &self.enabled())?;
        map.serialize_entry("auth_oidc", &self.is(AuthProvider::Oidc))?;
        map.serialize_entry("auth_clerk", &self.is(AuthProvider::Clerk))?;
        map.serialize_entry("auth_workos", &self.is(AuthProvider::Workos))?;
        map.serialize_entry("auth_provider", self.provider_name())?;
        map.end()
    }
}

/// Which optional port groups `baukit.toml` declares explicitly.
#[derive(Debug, Serialize)]
pub(crate) struct DeclaredPorts {
    #[serde(rename = "dev_ports_declared")]
    pub(crate) dev: bool,
    #[serde(rename = "web_preview_declared")]
    pub(crate) web_preview: bool,
    #[serde(rename = "service_ports_declared")]
    pub(crate) service: bool,
}

/// One `[quality.ci.env]` entry, with the value as a YAML double-quoted scalar.
#[derive(Debug, Serialize)]
pub(crate) struct CiEnvEntry {
    pub(crate) name: String,
    pub(crate) value: String,
}

#[derive(Debug, Serialize)]
pub(crate) struct TemplateContext {
    pub(crate) app_name: String,
    pub(crate) app_crate: String,
    pub(crate) app_env: String,
    pub(crate) template_version: String,
    pub(crate) baukit_dependencies: String,
    pub(crate) baukit_web_typescript_dependencies: String,
    pub(crate) baukit_web_typescript_dev_dependencies: String,
    pub(crate) baukit_mobile_typescript_dependencies: String,
    pub(crate) baukit_mobile_typescript_dev_dependencies: String,
    pub(crate) baukit_pnpm_overrides: String,
    pub(crate) baukit_manifest: String,
    pub(crate) baukit_dependency_description: String,
    pub(crate) baukit_typescript_dependency_description: String,
    pub(crate) product_description: String,
    #[serde(flatten)]
    pub(crate) components: Components,
    pub(crate) platform_migration: String,
    pub(crate) remote_mcp_client_scopes: &'static str,
    #[serde(flatten)]
    pub(crate) auth: AuthContext,
    pub(crate) quality_strict: bool,
    pub(crate) ci_timeout_minutes: u16,
    pub(crate) ci_env: Vec<CiEnvEntry>,
    pub(crate) login_theme: String,
    pub(crate) mobile_client_id: String,
    pub(crate) mobile_redirect_path: String,
    pub(crate) open_registration: bool,
    pub(crate) port_offset: u32,
    pub(crate) postgres_host_port: u16,
    pub(crate) api_host_port: u16,
    pub(crate) ops_host_port: u16,
    pub(crate) keycloak_host_port: u16,
    pub(crate) redis_host_port: u16,
    pub(crate) web_port: u16,
    pub(crate) web_preview_port: u16,
    pub(crate) web_origin_ports: Vec<u16>,
    pub(crate) metro_port: Option<u16>,
    pub(crate) local_callback_port: u16,
    #[serde(flatten)]
    pub(crate) declared_ports: DeclaredPorts,
    pub(crate) api_container_port: u16,
    pub(crate) ops_container_port: u16,
    pub(crate) qa_ports: crate::ports::QaPorts,
    pub(crate) gitops: GitopsContext,
    /// `[postgres] owner_create_role` from `baukit.toml`.
    pub(crate) postgres_owner_create_role: bool,
    /// RFC 9116 `Expires` for every rendered `security.txt`.
    pub(crate) security_txt_expires: String,
}

/// `[gitops]` from `baukit.toml`, resolved for the `deploy/gitops` templates.
#[derive(Debug, Serialize)]
pub(crate) struct GitopsContext {
    pub(crate) domain: String,
    pub(crate) registry: String,
    /// Empty unless `[gitops] lab_registry` is set.
    pub(crate) lab_registry: String,
    pub(crate) pull_registry: String,
    pub(crate) ghcr_pull_secret: bool,
    pub(crate) identity_url: String,
    pub(crate) realm: String,
    /// `[gitops] released_by = "external"`: another repository releases the product.
    pub(crate) external_release: bool,
}

pub(crate) type RenderedFiles = BTreeMap<PathBuf, Vec<u8>>;

struct Renderer<'a> {
    environment: Environment<'a>,
    context: &'a TemplateContext,
    rendered: RenderedFiles,
}

impl<'a> Renderer<'a> {
    fn new(context: &'a TemplateContext) -> Self {
        let mut environment = Environment::new();
        environment.set_undefined_behavior(UndefinedBehavior::SemiStrict);
        environment.set_keep_trailing_newline(true);
        Self {
            environment,
            context,
            rendered: BTreeMap::new(),
        }
    }

    fn directory(&mut self, directory: &Dir<'_>) -> Result<()> {
        render_directory(
            directory,
            &self.environment,
            self.context,
            &mut self.rendered,
            false,
        )
    }

    /// Renders a component template and, for products with auth, its `__auth__` overlay.
    fn component(&mut self, directory: &Dir<'_>) -> Result<()> {
        self.directory(directory)?;
        if self.context.auth.enabled()
            && let Some(overlay) = directory.get_dir("__auth__")
        {
            render_directory(
                overlay,
                &self.environment,
                self.context,
                &mut self.rendered,
                true,
            )?;
        }
        Ok(())
    }
}

/// What the workflows install Corepack with. A backend-only product without the strict gate runs no Node.js.
const COREPACK_BOOTSTRAP: [&str; 3] = [
    ".github/corepack/package.json",
    ".github/corepack/package-lock.json",
    "scripts/install-corepack.sh",
];

pub(crate) fn render_product(
    context: &TemplateContext,
    options: &NewOptions,
) -> Result<RenderedFiles> {
    let components = options.components;
    let mut renderer = Renderer::new(context);
    renderer.directory(&COMMON_TEMPLATE)?;
    add_common_files(&mut renderer.rendered)?;
    add_agent_skills(&mut renderer.rendered, components)?;
    if components.backend() {
        renderer.component(&BACKEND_TEMPLATE)?;
        renderer.rendered.insert(
            PathBuf::from("backend/clippy.toml"),
            CLIPPY_CONFIG.as_bytes().to_vec(),
        );
        if components.worker() {
            renderer.directory(&WORKER_TEMPLATE)?;
            renderer.rendered.remove(Path::new(&format!(
                "backend/crates/{}-bin/src/bin/purge.rs",
                context.app_name
            )));
        }
    }
    if components.mobile() {
        renderer.component(&MOBILE_TEMPLATE)?;
        renderer.rendered.insert(
            PathBuf::from("scripts/ci-java.sh"),
            CI_JAVA_SCRIPT.as_bytes().to_vec(),
        );
        add_mobile_worker_scripts(&mut renderer.rendered)?;
        add_privacy_manifest(&mut renderer.rendered)?;
    }
    if components.web() {
        renderer.component(&WEB_TEMPLATE)?;
    }
    if !components.web() && !components.mobile() {
        renderer.rendered.remove(Path::new("scripts/new-clones.py"));
        if !context.quality_strict {
            for path in COREPACK_BOOTSTRAP {
                renderer.rendered.remove(Path::new(path));
            }
        }
    }
    if context.components.mcp() {
        renderer.directory(&MCP_REMOTE_TEMPLATE)?;
    }
    if context.components.platform() {
        renderer.component(&PLATFORM_TEMPLATE)?;
        add_platform_files(context, &mut renderer.rendered)?;
    }
    add_security_txt(&renderer.environment, context, &mut renderer.rendered)?;
    let mut rendered = renderer.rendered;
    let source = render_manifest(context, options);
    if components.backend() {
        let manifest: Manifest = toml::from_str(&source)?;
        rendered.insert(
            PathBuf::from("backend/Dockerfile"),
            render_dockerfile(&manifest)?.into_bytes(),
        );
    }
    if components.web() {
        let manifest: Manifest = toml::from_str(&source)?;
        for (path, content) in render_web_image(&manifest)? {
            rendered.insert(path, content.into_bytes());
        }
    }
    rendered.insert(PathBuf::from("baukit.toml"), source.into_bytes());
    if context.gitops.external_release {
        remove_release_files(&mut rendered)?;
    }
    let architecture = architecture::render(&RenderedTree::new(&rendered))?;
    rendered.insert(PathBuf::from(ARCHITECTURE_PATH), architecture.into_bytes());
    add_template_files_manifest(&mut rendered)?;
    Ok(rendered)
}

/// Symlinks written next to the rendered files, as `(link, target)` pairs relative to the product root.
pub(crate) const RENDERED_SYMLINKS: &[(&str, &str)] = &[("AGENTS.md", AGENT_GUIDE)];

const AGENT_GUIDE: &str = "CLAUDE.md";
const AGENT_RULES: &str = include_str!("../../../lint/agent-rules.md");
const CI_JAVA_SCRIPT: &str = include_str!("../../../scripts/ci-java.sh");
const CLIPPY_CONFIG: &str = include_str!("../../../lint/rust/clippy.toml");
const AGENT_RULES_START: &str = "<!-- baukit:agent-rules:start -->\n";
const AGENT_RULES_END: &str = "<!-- baukit:agent-rules:end -->\n";

fn add_common_files(rendered: &mut RenderedFiles) -> Result<()> {
    let guide_path = Path::new(AGENT_GUIDE);
    let guide = rendered
        .get(guide_path)
        .ok_or_else(|| anyhow!("common template is missing {AGENT_GUIDE}"))?;
    let guide = with_agent_rules(std::str::from_utf8(guide)?)?;
    rendered.insert(guide_path.to_path_buf(), guide.into_bytes());
    rendered.insert(
        PathBuf::from("tests/fixtures/resource-budget-measurements-v1.json"),
        include_bytes!("../../../fixtures/limits/resource-budget-measurements-v1.json").to_vec(),
    );
    Ok(())
}

/// Fills the empty managed block in the agent guide with baukit's shared agent rules.
fn with_agent_rules(guide: &str) -> Result<String> {
    let empty_block = format!("{AGENT_RULES_START}{AGENT_RULES_END}");
    if guide.matches(&empty_block).count() != 1 {
        bail!("{AGENT_GUIDE} template must hold exactly one empty managed agent-rules block");
    }
    Ok(guide.replace(
        &empty_block,
        &format!("{AGENT_RULES_START}{AGENT_RULES}{AGENT_RULES_END}"),
    ))
}

const SECURITY_TXT_TEMPLATE: &str = include_str!("../../../templates/security/security.txt.jinja");
const WELL_KNOWN_SECURITY_TXT: &str = "public/.well-known/security.txt";

/// Writes `security.txt` for each public origin: the web build, the Expo web export when it is
/// the only web client, and the API, which serves the file from its binary crate.
fn add_security_txt(
    environment: &Environment<'_>,
    context: &TemplateContext,
    rendered: &mut RenderedFiles,
) -> Result<()> {
    let components = context.components;
    let mut files = Vec::new();
    if components.web() {
        files.push((format!("web/{WELL_KNOWN_SECURITY_TXT}"), Vec::new()));
    } else if components.mobile() && components.pwa() {
        files.push((format!("mobile/{WELL_KNOWN_SECURITY_TXT}"), Vec::new()));
    }
    if components.backend() {
        files.push((
            format!("backend/crates/{}-bin/src/security.txt", context.app_name),
            api_canonicals(&context.app_name, &context.gitops.domain),
        ));
    }
    for (path, canonicals) in files {
        let text = environment.render_str(
            SECURITY_TXT_TEMPLATE,
            context! { context => context, canonicals => canonicals },
        )?;
        rendered.insert(PathBuf::from(path), text.into_bytes());
    }
    Ok(())
}

/// The Expo privacy manifest follows from the rendered data inventory, as `baukit compliance
/// render` writes it later.
fn add_privacy_manifest(rendered: &mut RenderedFiles) -> Result<()> {
    let inventory = rendered
        .get(Path::new(crate::compliance::inventory::INVENTORY_PATH))
        .map(|bytes| toml::from_slice(bytes))
        .transpose()?;
    rendered.insert(
        PathBuf::from(crate::compliance::inventory::MOBILE_PRIVACY_MANIFEST),
        crate::compliance::inventory::stores::expo_privacy_manifest(inventory.as_ref())?
            .into_bytes(),
    );
    Ok(())
}

/// The Expo web export builds its PWA worker with the web template's scripts.
fn add_mobile_worker_scripts(rendered: &mut RenderedFiles) -> Result<()> {
    for name in ["build-sw.mjs", "build-sw.test.mjs"] {
        let source = WEB_TEMPLATE
            .get_file(format!("web/scripts/{name}"))
            .ok_or_else(|| anyhow!("web template is missing {name}"))?;
        rendered.insert(
            PathBuf::from(format!("mobile/scripts/{name}")),
            source.contents().to_vec(),
        );
    }
    Ok(())
}

const AUTH_RATE_LIMIT_DESCRIPTION: &str = "The rate limit was exceeded; wait for Retry-After. After grant_limit_reached, wait until details.resetsAt.";

#[derive(serde::Deserialize)]
struct OpenApiFragment {
    paths: serde_json::Map<String, serde_json::Value>,
    schemas: serde_json::Map<String, serde_json::Value>,
}

fn schema_object<'a>(
    schema: &'a mut serde_json::Value,
    pointer: &str,
) -> Result<&'a mut serde_json::Map<String, serde_json::Value>> {
    schema
        .pointer_mut(pointer)
        .and_then(serde_json::Value::as_object_mut)
        .ok_or_else(|| anyhow!("backend OpenAPI schema has no {pointer} object"))
}

fn add_platform_files(context: &TemplateContext, rendered: &mut RenderedFiles) -> Result<()> {
    let schema_path = Path::new("backend/openapi.json");
    let mut schema: serde_json::Value = serde_json::from_slice(
        rendered
            .get(schema_path)
            .ok_or_else(|| anyhow!("backend OpenAPI schema is missing"))?,
    )?;
    let mut inbound: serde_json::Value =
        serde_json::from_str(include_str!("../../resources/platform-openapi.json"))?;
    if context.auth.enabled() {
        schema_object(&mut inbound, "/post")?.insert("x-access".to_owned(), "public".into());
        schema_object(&mut inbound, "/post/responses/429")?
            .insert("description".to_owned(), AUTH_RATE_LIMIT_DESCRIPTION.into());
        let organizations: OpenApiFragment = serde_json::from_str(include_str!(
            "../../resources/platform-organizations-openapi.json"
        ))?;
        schema_object(&mut schema, "/paths")?.extend(organizations.paths);
        schema_object(&mut schema, "/components/schemas")?.extend(organizations.schemas);
    }
    schema_object(&mut schema, "/paths")?.insert("/platform/inbound".to_owned(), inbound);
    rendered.insert(
        schema_path.to_path_buf(),
        format!("{}\n", serde_json::to_string_pretty(&schema)?).into_bytes(),
    );
    rendered.insert(
        PathBuf::from(&context.platform_migration),
        include_bytes!("../../../rust/crates/baukit-suite/migrations/004_platform.sql").to_vec(),
    );
    Ok(())
}

pub(crate) fn render_directory(
    directory: &Dir<'_>,
    environment: &Environment<'_>,
    context: &TemplateContext,
    rendered: &mut RenderedFiles,
    auth_overlay: bool,
) -> Result<()> {
    for file in directory.files() {
        let relative = file.path();
        if relative == Path::new("backend/Dockerfile.jinja")
            || relative == Path::new(WEB_DOCKERFILE_TEMPLATE)
            || relative == Path::new(WEB_DOCKERIGNORE_TEMPLATE)
        {
            continue;
        }
        if !context.auth.is(AuthProvider::Oidc)
            && !context.components.backend()
            && is_client_stack_only(relative)
        {
            continue;
        }
        if context.auth.is(AuthProvider::Oidc) && is_provider_shaped_realm_only(relative) {
            continue;
        }
        if is_ghcr_pull_secret(relative) && !context.gitops.ghcr_pull_secret {
            continue;
        }
        if is_auth_only(relative) && (!context.auth.enabled() || !auth_overlay) {
            continue;
        }
        if is_strict_only(relative) && !context.quality_strict {
            continue;
        }
        if is_backend_only(relative) && !context.components.backend() {
            continue;
        }
        let mut name = without_overlay_dirs(relative);
        if is_image(relative) {
            rendered.insert(PathBuf::from(name), file.contents().to_vec());
            continue;
        }
        let source = file
            .contents_utf8()
            .ok_or_else(|| anyhow!("template {} is not UTF-8", relative.display()))?;
        if name.ends_with(".jinja") {
            name.truncate(name.len() - ".jinja".len());
        }
        let mut output = environment
            .render_str(source, context!(context))
            .with_context(|| format!("could not render template {}", relative.display()))?;
        if !source.is_empty() && output.trim().is_empty() {
            continue;
        }
        if name.ends_with("Cargo.toml") && context.app_crate != context.app_name {
            output = output.replace(
                &format!("{}-", context.app_crate),
                &format!("{}-", context.app_name),
            );
        }
        let output_path = PathBuf::from(name.replace("__app__", &context.app_name));
        rendered.insert(output_path, output.into_bytes());
    }
    let (overlays, plain): (Vec<_>, Vec<_>) = directory
        .dirs()
        .partition(|child| child.path().ends_with("__backend__"));
    for child in plain.into_iter().chain(overlays) {
        if !context.auth.is(AuthProvider::Oidc)
            && !context.components.backend()
            && is_client_stack_only(child.path())
        {
            continue;
        }
        if is_auth_only(child.path()) && !auth_overlay {
            continue;
        }
        if is_strict_only(child.path()) && !context.quality_strict {
            continue;
        }
        if is_backend_only(child.path()) && !context.components.backend() {
            continue;
        }
        render_directory(child, environment, context, rendered, auth_overlay)?;
    }
    Ok(())
}

pub(crate) fn product_description(options: &NewOptions) -> String {
    let mut capabilities = Vec::new();
    if options.components.backend() {
        capabilities.push("Rust backend");
    }
    if options.components.worker() {
        capabilities.push("durable worker");
    }
    if options.components.web() {
        capabilities.push("web app");
    }
    if options.components.mobile() {
        capabilities.push("mobile app");
    }
    if options.components.mcp() {
        capabilities.push("MCP server");
    }
    format!("Baukit product with {}", capabilities.join(", "))
}

pub(crate) fn is_client_stack_only(path: &Path) -> bool {
    const STACK_PATHS: [&str; 4] = [
        "web/e2e/playwright.stack.config.ts",
        "web/e2e/playwright.faults.config.ts",
        "web/e2e/stack",
        "web/e2e/faults",
    ];
    let value = path.to_string_lossy();
    STACK_PATHS.iter().any(|stack| value.contains(stack))
}

pub(crate) fn is_provider_shaped_realm_only(path: &Path) -> bool {
    path.parent()
        .is_some_and(|parent| parent.ends_with("src/sign-in"))
        && path.file_name().is_some_and(|name| {
            let name = name.to_string_lossy();
            name.starts_with("local.")
                || name.starts_with("lab.")
                || name.starts_with("production.")
        })
        || path.file_name().is_some_and(|name| {
            let name = name.to_string_lossy();
            name.starts_with("check-production-bundle")
                || name == "sign-in-config.test.mjs"
                || name == "app-config.test.ts"
        })
}

fn is_ghcr_pull_secret(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name == "ghcr-pull-secret.enc.yaml")
}

pub(crate) fn is_auth_only(path: &Path) -> bool {
    path.components()
        .any(|component| component.as_os_str() == "__auth__")
}

pub(crate) fn is_strict_only(path: &Path) -> bool {
    path.components()
        .any(|component| component.as_os_str() == "__strict__")
}

pub(crate) fn is_backend_only(path: &Path) -> bool {
    path.components()
        .any(|component| component.as_os_str() == "__backend__")
}

fn without_overlay_dirs(relative: &Path) -> String {
    relative
        .to_string_lossy()
        .replace("__auth__/", "")
        .replace("__strict__/", "")
        .replace("__backend__/", "")
}

/// Images, such as screenshot baselines, are copied byte for byte.
fn is_image(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension == "png")
}

#[cfg(test)]
mod generator_tests {
    use std::{collections::BTreeMap, path::PathBuf};

    use include_dir::{Dir, DirEntry, File};
    use minijinja::Environment;

    use super::{AuthContext, DeclaredPorts, Renderer, TemplateContext, render_directory};
    use crate::REMOTE_MCP_CLIENT_SCOPES;
    use crate::{Component, Components};

    static CONDITIONAL_ENTRIES: &[DirEntry<'_>] = &[
        DirEntry::File(File::new(
            "skipped.rs.jinja",
            b"{% if context.quality_strict %}fn main() {}{% endif %}\n",
        )),
        DirEntry::File(File::new(".gitkeep", b"")),
    ];
    static CONDITIONAL_TEMPLATE: Dir<'_> = Dir::new("", CONDITIONAL_ENTRIES);
    static UNKNOWN_NAME_ENTRIES: &[DirEntry<'_>] = &[DirEntry::File(File::new(
        "base.py",
        b"revision = f\"{base}^{{commit}}\"\n",
    ))];
    static UNKNOWN_NAME_TEMPLATE: Dir<'_> = Dir::new("", UNKNOWN_NAME_ENTRIES);

    #[test]
    fn templates_rendering_to_whitespace_are_skipped_but_empty_sources_are_kept()
    -> anyhow::Result<()> {
        let mut rendered = BTreeMap::new();

        render_directory(
            &CONDITIONAL_TEMPLATE,
            &Environment::new(),
            &test_context()?,
            &mut rendered,
            false,
        )?;

        assert_eq!(
            rendered,
            BTreeMap::from([(PathBuf::from(".gitkeep"), Vec::new())])
        );
        Ok(())
    }

    #[test]
    fn a_template_that_prints_an_unknown_name_fails_and_is_named() -> anyhow::Result<()> {
        let context = test_context()?;

        let rendered = Renderer::new(&context).directory(&UNKNOWN_NAME_TEMPLATE);

        assert_eq!(
            rendered.map_err(|error| error.to_string()),
            Err("could not render template base.py".to_owned())
        );
        Ok(())
    }

    #[test]
    fn a_file_of_the_backend_overlay_replaces_the_file_beside_it() -> anyhow::Result<()> {
        static OVERLAY_FILES: &[DirEntry<'_>] = &[DirEntry::File(File::new(
            "__backend__/web/home.png",
            b"with a backend",
        ))];
        static PLAIN_FILES: &[DirEntry<'_>] = &[DirEntry::File(File::new(
            "web/home.png",
            b"without a backend",
        ))];
        static ENTRIES: &[DirEntry<'_>] = &[
            DirEntry::Dir(Dir::new("__backend__", OVERLAY_FILES)),
            DirEntry::Dir(Dir::new("web", PLAIN_FILES)),
        ];
        static TEMPLATE: Dir<'_> = Dir::new("", ENTRIES);
        let mut context = test_context()?;

        for (components, expected) in [
            (
                Components::from([Component::Backend, Component::Web]),
                "with a backend",
            ),
            (Components::from([Component::Web]), "without a backend"),
        ] {
            context.components = components;
            let mut rendered = BTreeMap::new();
            render_directory(
                &TEMPLATE,
                &Environment::new(),
                &context,
                &mut rendered,
                false,
            )?;
            assert_eq!(
                rendered,
                BTreeMap::from([(PathBuf::from("web/home.png"), expected.as_bytes().to_vec())])
            );
        }
        Ok(())
    }

    #[test]
    fn images_reach_the_generated_tree_unchanged() -> anyhow::Result<()> {
        const PNG: &[u8] = &[0x89, b'P', b'N', b'G', b'{', b'{', 0xff];
        static ENTRIES: &[DirEntry<'_>] = &[DirEntry::File(File::new("web/home.png", PNG))];
        static IMAGES: Dir<'_> = Dir::new("", ENTRIES);
        let mut rendered = BTreeMap::new();

        render_directory(
            &IMAGES,
            &Environment::new(),
            &test_context()?,
            &mut rendered,
            false,
        )?;

        assert_eq!(
            rendered,
            BTreeMap::from([(PathBuf::from("web/home.png"), PNG.to_vec())])
        );
        Ok(())
    }

    fn test_context() -> anyhow::Result<TemplateContext> {
        Ok(TemplateContext {
            app_name: "cache-test".to_owned(),
            app_crate: "cache_test".to_owned(),
            app_env: "CACHE_TEST".to_owned(),
            template_version: "0.0.0".to_owned(),
            baukit_dependencies: String::new(),
            baukit_web_typescript_dependencies: String::new(),
            baukit_web_typescript_dev_dependencies: String::new(),
            baukit_mobile_typescript_dependencies: String::new(),
            baukit_mobile_typescript_dev_dependencies: String::new(),
            baukit_pnpm_overrides: String::new(),
            baukit_manifest: String::new(),
            baukit_dependency_description: String::new(),
            baukit_typescript_dependency_description: String::new(),
            product_description: String::new(),
            components: Components::from([Component::Backend]),
            platform_migration: crate::PLATFORM_MIGRATION_PATH.to_owned(),
            remote_mcp_client_scopes: REMOTE_MCP_CLIENT_SCOPES,
            auth: AuthContext(None),
            quality_strict: false,
            ci_timeout_minutes: 90,
            ci_env: Vec::new(),
            login_theme: "baukit-accessible".to_owned(),
            mobile_client_id: "product-mobile".to_owned(),
            mobile_redirect_path: "oauth".to_owned(),
            open_registration: false,
            port_offset: 0,
            postgres_host_port: 5432,
            api_host_port: 8080,
            ops_host_port: 9090,
            keycloak_host_port: 8081,
            redis_host_port: 6379,
            web_port: 5173,
            web_preview_port: 4173,
            web_origin_ports: vec![5173],
            metro_port: None,
            local_callback_port: crate::ports::LOCAL_CALLBACK_PORT,
            declared_ports: DeclaredPorts {
                dev: false,
                web_preview: false,
                service: false,
            },
            api_container_port: 8080,
            ops_container_port: 9090,
            qa_ports: crate::ports::PortConfiguration::new(0)?.qa_ports()?,
            gitops: super::GitopsContext {
                domain: "lab.example.com".to_owned(),
                registry: "ghcr.io/example".to_owned(),
                lab_registry: String::new(),
                pull_registry: "ghcr.io/example".to_owned(),
                ghcr_pull_secret: true,
                identity_url: "https://id.lab.example.com".to_owned(),
                realm: "cache-test".to_owned(),
                external_release: false,
            },
            postgres_owner_create_role: false,
            security_txt_expires: "2027-01-01T00:00:00Z".to_owned(),
        })
    }
}
