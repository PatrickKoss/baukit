//! What a product's repository says about the data it stores and where it sends data.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use proc_macro2::{Delimiter, TokenStream, TokenTree};

use super::{
    keys::Keys,
    sql::{self, Schema},
};
use crate::manifest::read_manifest;

const DEFAULT_MIGRATIONS: &str = "backend/migrations";
const DEFAULT_OPENAPI: &str = "backend/openapi.json";
pub(crate) const BACKEND: &str = "backend";
/// The `baukit-egress` types that open or count a connection under a destination name.
pub(crate) const EGRESS_CLIENTS: [&str; 4] = [
    "GuardedClient",
    "GuardedConnector",
    "GuardedGrpcChannel",
    "UnguardedCalls",
];
const HTTP_METHODS: [&str; 7] = ["get", "put", "post", "delete", "patch", "head", "options"];

/// Egress destinations that baukit crates open on the product's behalf: crate, the feature that
/// compiles the client in (`None` when the crate always does), and the destination name.
pub const CRATE_DESTINATIONS: [(&str, Option<&str>, &str); 8] = [
    ("baukit-archive-s3", None, "audit-archive"),
    ("baukit-auth", None, "oidc"),
    ("baukit-auth", Some("browser-session"), "idp"),
    ("baukit-erasure", None, "keycloak-admin"),
    ("baukit-flags", None, "flagd"),
    ("baukit-mcp", None, "mcp-introspection"),
    ("baukit-push", None, "expo"),
    ("baukit-suite", Some("delivery"), "suite-peer"),
];

/// A migration file the reader could not follow.
#[derive(Debug, Clone)]
pub struct MigrationProblem {
    pub path: String,
    pub message: String,
}

/// Facts read from the product repository.
#[derive(Debug, Default)]
pub struct Product {
    pub migrations_dir: String,
    pub has_migrations: bool,
    pub schema: Schema,
    pub keys: Keys,
    pub migration_problems: Vec<MigrationProblem>,
    /// Concatenated non-test backend Rust source.
    pub backend_source: String,
    /// `METHOD /path` for every operation in the OpenAPI schema.
    pub routes: BTreeSet<String>,
    /// Destination name and where it comes from (a source file or a crate).
    pub destinations: BTreeMap<String, String>,
}

impl Product {
    /// Reads the migrations, backend source, OpenAPI schema and dependencies under `root`.
    ///
    /// # Errors
    ///
    /// Returns an error when a file exists but cannot be read or parsed.
    pub fn read(root: &Path) -> Result<Self> {
        let (migrations_dir, openapi) = layout(root);
        let mut product = Self {
            migrations_dir: migrations_dir.clone(),
            ..Self::default()
        };
        read_migrations(root, &migrations_dir, &mut product)?;
        let sources = rust_sources(&root.join(BACKEND))?;
        for (path, text) in &sources {
            if EGRESS_CLIENTS.iter().any(|client| text.contains(client)) {
                for name in literal_destinations(text) {
                    product
                        .destinations
                        .entry(name)
                        .or_insert_with(|| relative(root, path));
                }
            }
            product.backend_source.push_str(text);
            product.backend_source.push('\n');
        }
        for (name, origin) in crate_destinations(&root.join(BACKEND))? {
            product.destinations.entry(name).or_insert(origin);
        }
        product.routes = routes(&root.join(openapi))?;
        Ok(product)
    }
}

impl Product {
    /// Whether the product serves `METHOD /path`, from the OpenAPI schema or, for a route the schema
    /// leaves out, a string literal in the backend source.
    pub(super) fn serves(&self, route: &str) -> bool {
        self.routes.contains(route)
            || route.split_once(' ').is_some_and(|(method, path)| {
                HTTP_METHODS.contains(&method.to_lowercase().as_str())
                    && path.starts_with('/')
                    && self.backend_source.contains(&format!("\"{path}\""))
            })
    }
}

fn layout(root: &Path) -> (String, String) {
    let Ok(manifest) = read_manifest(root) else {
        return (DEFAULT_MIGRATIONS.to_owned(), DEFAULT_OPENAPI.to_owned());
    };
    let migrations = manifest
        .doctor
        .migrations
        .unwrap_or_else(|| DEFAULT_MIGRATIONS.to_owned());
    (migrations, manifest.openapi.schema)
}

/// The path under `root` and the text of every migration of the product, in the order they run.
///
/// # Errors
///
/// Returns an error when a migration cannot be read.
pub fn migrations(root: &Path) -> Result<Vec<(String, String)>> {
    let (directory, _) = layout(root);
    migrations_in(root, &directory)
}

fn migrations_in(root: &Path, directory: &str) -> Result<Vec<(String, String)>> {
    let path = root.join(directory);
    let entries = match fs::read_dir(&path) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(error).with_context(|| format!("failed to read {}", path.display()));
        }
    };
    let mut files: Vec<PathBuf> = entries
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<io::Result<_>>()?;
    files.retain(|file| file.extension().is_some_and(|extension| extension == "sql"));
    files.sort();
    files
        .iter()
        .map(|file| {
            let text = fs::read_to_string(file)
                .with_context(|| format!("failed to read {}", file.display()))?;
            Ok((relative(root, file), text))
        })
        .collect()
}

fn read_migrations(root: &Path, directory: &str, product: &mut Product) -> Result<()> {
    let files = migrations_in(root, directory)?;
    product.has_migrations = !files.is_empty();
    for (path, text) in files {
        product.keys.apply(&text);
        if let Err(error) = sql::apply(&mut product.schema, &text) {
            product.migration_problems.push(MigrationProblem {
                path,
                message: error.to_string(),
            });
        }
    }
    Ok(())
}

/// Non-test `.rs` files under `backend/crates/*/src`, sorted by path.
pub(crate) fn rust_sources(backend: &Path) -> Result<Vec<(PathBuf, String)>> {
    let mut files = Vec::new();
    let crates = backend.join("crates");
    if !crates.is_dir() {
        return Ok(files);
    }
    let mut pending = vec![crates];
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(&directory)? {
            let path = entry?.path();
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("");
            if path.is_dir() {
                if !matches!(name, "tests" | "target" | "benches" | "examples") {
                    pending.push(path);
                }
                continue;
            }
            let in_src = path.components().any(|part| part.as_os_str() == "src");
            if in_src && name.ends_with(".rs") && !name.ends_with("_tests.rs") && name != "tests.rs"
            {
                let text = fs::read_to_string(&path)
                    .with_context(|| format!("failed to read {}", path.display()))?;
                files.push((path, text));
            }
        }
    }
    files.sort();
    Ok(files)
}

/// Destinations that baukit crates open, from the features of every backend manifest.
fn crate_destinations(backend: &Path) -> Result<Vec<(String, String)>> {
    let mut features: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut manifests = vec![backend.join("Cargo.toml")];
    let crates = backend.join("crates");
    if crates.is_dir() {
        for entry in fs::read_dir(&crates)? {
            manifests.push(entry?.path().join("Cargo.toml"));
        }
    }
    for manifest in manifests {
        let Ok(text) = fs::read_to_string(&manifest) else {
            continue;
        };
        let value: toml::Value = toml::from_str(&text)
            .with_context(|| format!("failed to parse {}", manifest.display()))?;
        collect_baukit_features(&value, &mut features);
    }
    Ok(CRATE_DESTINATIONS
        .iter()
        .filter(|(krate, feature, _)| {
            features
                .get(*krate)
                .is_some_and(|enabled| feature.is_none_or(|feature| enabled.contains(feature)))
        })
        .map(|(krate, _, destination)| ((*destination).to_owned(), format!("crate {krate}")))
        .collect())
}

fn collect_baukit_features(
    manifest: &toml::Value,
    features: &mut BTreeMap<String, BTreeSet<String>>,
) {
    let tables = [
        manifest.get("dependencies"),
        manifest
            .get("workspace")
            .and_then(|workspace| workspace.get("dependencies")),
    ];
    for table in tables
        .into_iter()
        .flatten()
        .filter_map(toml::Value::as_table)
    {
        for (name, dependency) in table {
            if !name.starts_with("baukit-") {
                continue;
            }
            let enabled = features.entry(name.clone()).or_default();
            let listed = dependency
                .get("features")
                .and_then(toml::Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(toml::Value::as_str);
            enabled.extend(listed.map(str::to_owned));
        }
    }
}

fn routes(path: &Path) -> Result<BTreeSet<String>> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
        Err(error) => {
            return Err(error).with_context(|| format!("failed to read {}", path.display()));
        }
    };
    let schema: serde_json::Value = serde_json::from_str(&text)
        .with_context(|| format!("failed to parse {}", path.display()))?;
    let mut routes = BTreeSet::new();
    let Some(paths) = schema.get("paths").and_then(serde_json::Value::as_object) else {
        return Ok(routes);
    };
    for (route, operations) in paths {
        for method in HTTP_METHODS {
            if operations.get(method).is_some() {
                routes.insert(format!("{} {route}", method.to_uppercase()));
            }
        }
    }
    Ok(routes)
}

pub(crate) fn relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

const CONSTRUCTORS: [&str; 2] = ["new", "with_resolver"];

fn literal_destinations(source: &str) -> Vec<String> {
    let Ok(stream) = source.parse::<TokenStream>() else {
        return Vec::new();
    };
    let mut found = Vec::new();
    visit_destinations(stream, &mut found);
    found
}

fn visit_destinations(stream: TokenStream, found: &mut Vec<String>) {
    let tokens: Vec<TokenTree> = stream.into_iter().collect();
    let mut rest = tokens.as_slice();
    while let [first, following @ ..] = rest {
        if is_cfg_test(rest) {
            rest = after_item(following);
            continue;
        }
        rest = following;
        match first {
            TokenTree::Group(group) => visit_destinations(group.stream(), found),
            TokenTree::Ident(client) if EGRESS_CLIENTS.iter().any(|name| client == name) => {
                if let Some(name) = constructor_literal(following) {
                    found.push(name);
                }
            }
            _ => {}
        }
    }
}

fn is_punct(token: &TokenTree, expected: char) -> bool {
    matches!(token, TokenTree::Punct(punct) if punct.as_char() == expected)
}

fn is_cfg_test(tokens: &[TokenTree]) -> bool {
    let [first, TokenTree::Group(attribute), ..] = tokens else {
        return false;
    };
    if !is_punct(first, '#') || attribute.delimiter() != Delimiter::Bracket {
        return false;
    }
    let inner: Vec<TokenTree> = attribute.stream().into_iter().collect();
    matches!(
        inner.as_slice(),
        [TokenTree::Ident(name), TokenTree::Group(args)]
            if name == "cfg"
                && args.delimiter() == Delimiter::Parenthesis
                && args.stream().to_string().trim() == "test"
    )
}

fn after_item(tokens: &[TokenTree]) -> &[TokenTree] {
    let mut rest = tokens;
    while let [first, following @ ..] = rest {
        rest = following;
        match first {
            TokenTree::Punct(punct) if punct.as_char() == ';' => return rest,
            TokenTree::Group(group) if group.delimiter() == Delimiter::Brace => return rest,
            _ => {}
        }
    }
    rest
}

fn constructor_literal(tokens: &[TokenTree]) -> Option<String> {
    let path = after_colon_pair(tokens)?;
    let path = match path {
        [open, ..] if is_punct(open, '<') => after_colon_pair(after_generics(path)?)?,
        path => path,
    };
    let [TokenTree::Ident(name), TokenTree::Group(arguments), ..] = path else {
        return None;
    };
    if !CONSTRUCTORS.iter().any(|c| name == c) || arguments.delimiter() != Delimiter::Parenthesis {
        return None;
    }
    let mut arguments = arguments.stream().into_iter();
    let Some(TokenTree::Literal(literal)) = arguments.next() else {
        return None;
    };
    let raw = literal.to_string();
    let value = raw.strip_prefix('"')?.strip_suffix('"')?;
    if !arguments.next().is_none_or(|next| is_punct(&next, ',')) {
        return None;
    }
    Some(value.to_owned())
}

fn after_colon_pair(tokens: &[TokenTree]) -> Option<&[TokenTree]> {
    match tokens {
        [first, second, rest @ ..] if is_punct(first, ':') && is_punct(second, ':') => Some(rest),
        _ => None,
    }
}

fn after_generics(tokens: &[TokenTree]) -> Option<&[TokenTree]> {
    let mut depth = 0_usize;
    for (index, token) in tokens.iter().enumerate() {
        if is_punct(token, '<') {
            depth += 1;
        } else if is_punct(token, '>') {
            depth = depth.checked_sub(1)?;
        }
        if depth == 0 {
            return tokens.get(index + 1..);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn comments_and_test_modules_do_not_add_egress_destinations() -> Result<()> {
        let root = TempDir::new()?;
        let src = root.path().join("backend/crates/app/src");
        fs::create_dir_all(&src)?;
        fs::write(
            src.join("lib.rs"),
            r#"
// GuardedClient::new("commented-out", options)
/// GuardedClient::new("doc-example", options)
pub fn real() {
    let _ = GuardedClient::new("real-dest", options);
}

#[cfg(test)]
mod tests {
    fn helper() {
        let _ = GuardedClient::new("test-only", options);
    }
}
"#,
        )?;
        let product = Product::read(root.path())?;
        let names: Vec<&str> = product.destinations.keys().map(String::as_str).collect();
        assert_eq!(names, ["real-dest"]);
        Ok(())
    }
}
