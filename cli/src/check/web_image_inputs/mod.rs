mod scan;

use std::{
    collections::BTreeSet,
    fs, io,
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, Result};
use globset::{Glob, GlobSet, GlobSetBuilder};

use super::{CheckContext, Finding, Rule, relative, walk};
use crate::{
    Manifest,
    dockerfile::web::{FIXED_IMAGE_INPUTS, image_inputs},
};

const NAME: &str = "web-image-inputs";
const MANIFEST: &str = "baukit.toml";
const WEB_DIR: &str = "web";
const WEB_DOCKERFILE: &str = "web/Dockerfile";
const IGNORED_WEB_DIRS: [&str; 4] = ["dist", "coverage", "playwright-report", "test-results"];
const JS_TS_EXTENSIONS: [&str; 8] = ["ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs"];
const RESOLVE_EXTENSIONS: [&str; 13] = [
    ".ts", ".tsx", ".d.ts", ".mts", ".d.mts", ".cts", ".d.cts", ".js", ".jsx", ".mjs", ".cjs",
    ".json", ".css",
];

/// Fails when a file under `web/` that `pnpm build` reads imports a relative path outside `web/`
/// that is not copied into the web Docker image.
pub struct WebImageInputs;

impl Rule for WebImageInputs {
    fn name(&self) -> &'static str {
        NAME
    }

    fn run(&self, context: &CheckContext<'_>) -> Result<Vec<Finding>> {
        let root = context.root;
        if !root.join(WEB_DOCKERFILE).is_file() {
            return Ok(Vec::new());
        }
        let Some(manifest) = read_manifest(root)? else {
            return Ok(Vec::new());
        };
        if !manifest.capabilities.components.web() {
            return Ok(Vec::new());
        }

        let mut allowed: Vec<String> = FIXED_IMAGE_INPUTS.iter().map(|&s| s.to_owned()).collect();
        allowed.extend(image_inputs(&manifest)?);

        let web_root = root.join(WEB_DIR);
        let build_scope = BuildScope::from_web_dir(&web_root)?;
        let files = walk::files(&web_root, |path| is_scannable(path, &web_root))?;

        let mut findings = Vec::new();
        for path in files {
            let Ok(rel_to_web) = path.strip_prefix(&web_root) else {
                continue;
            };
            if !build_scope.includes(rel_to_web) {
                continue;
            }
            let source = fs::read_to_string(&path)
                .with_context(|| format!("failed to read {}", path.display()))?;
            let specifiers = if is_css(&path) {
                scan::scan_css(&source)
            } else {
                scan::scan_js(&source)
            };
            let shown = relative(root, &path);
            let parent = Path::new(&shown).parent().unwrap_or_else(|| Path::new(""));
            for spec in specifiers {
                if !is_relative_specifier(&spec.path) {
                    continue;
                }
                let cleaned = strip_query_and_hash(&spec.path);
                let resolved = normalize_relative(parent, cleaned);
                if Path::new(&resolved).starts_with(WEB_DIR) {
                    continue;
                }
                if is_covered(&resolved, &allowed) {
                    continue;
                }
                let suggested = suggest_input(root, &resolved);
                findings.push(
                    Finding::error(
                        NAME,
                        shown.as_str(),
                        format!(
                            "imports `{}` (`{resolved}`), which is outside `web/` and not in the web image inputs; \
                             add `{suggested}` to `[web.image] extra_inputs` in `baukit.toml` and run `baukit generate dockerfile`",
                            spec.path
                        ),
                    )
                    .at_line(spec.line),
                );
            }
        }
        Ok(findings)
    }
}

fn read_manifest(root: &Path) -> Result<Option<Manifest>> {
    let path = root.join(MANIFEST);
    let source = match fs::read_to_string(&path) {
        Ok(source) => source,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(error).with_context(|| format!("failed to read {}", path.display()));
        }
    };
    let manifest =
        toml::from_str(&source).with_context(|| format!("invalid {}", path.display()))?;
    Ok(Some(manifest))
}

fn is_css(path: &Path) -> bool {
    path.extension().and_then(|ext| ext.to_str()) == Some("css")
}

fn is_js_ts(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| JS_TS_EXTENSIONS.contains(&ext))
}

fn is_scannable(path: &Path, web_root: &Path) -> bool {
    if !is_js_ts(path) && !is_css(path) {
        return false;
    }
    let Ok(rel) = path.strip_prefix(web_root) else {
        return false;
    };
    !rel.components().any(|component| {
        matches!(component, Component::Normal(name) if name.to_str().is_some_and(|s| IGNORED_WEB_DIRS.contains(&s)))
    })
}

fn is_relative_specifier(specifier: &str) -> bool {
    specifier == "."
        || specifier == ".."
        || specifier.starts_with("./")
        || specifier.starts_with("../")
}

fn strip_query_and_hash(specifier: &str) -> &str {
    let without_hash = specifier.split('#').next().unwrap_or(specifier);
    without_hash.split('?').next().unwrap_or(without_hash)
}

fn normalize_relative(base: &Path, specifier: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    for component in base.join(specifier).components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if parts.last().is_some_and(|last| last != "..") {
                    parts.pop();
                } else {
                    parts.push("..".to_owned());
                }
            }
            Component::Normal(segment) => {
                parts.push(segment.to_string_lossy().into_owned());
            }
            Component::RootDir | Component::Prefix(_) => {}
        }
    }
    parts.join("/")
}

fn is_covered(resolved: &str, allowed: &[String]) -> bool {
    if resolved.starts_with("..") {
        return false;
    }
    let candidates = resolution_candidates(resolved);
    allowed.iter().any(|input| {
        let input_path = Path::new(input);
        candidates
            .iter()
            .any(|candidate| Path::new(candidate).starts_with(input_path))
    })
}

fn resolution_candidates(resolved: &str) -> Vec<String> {
    let mut candidates = vec![resolved.to_owned()];
    let path = Path::new(resolved);
    match path.extension().and_then(|ext| ext.to_str()) {
        None => {
            for ext in RESOLVE_EXTENSIONS {
                candidates.push(format!("{resolved}{ext}"));
                candidates.push(format!("{resolved}/index{ext}"));
            }
        }
        Some("js") => {
            if let Some(stem) = resolved.strip_suffix(".js") {
                candidates.push(format!("{stem}.ts"));
                candidates.push(format!("{stem}.tsx"));
            }
        }
        Some("jsx") => {
            if let Some(stem) = resolved.strip_suffix(".jsx") {
                candidates.push(format!("{stem}.tsx"));
            }
        }
        Some("mjs") => {
            if let Some(stem) = resolved.strip_suffix(".mjs") {
                candidates.push(format!("{stem}.mts"));
            }
        }
        Some("cjs") => {
            if let Some(stem) = resolved.strip_suffix(".cjs") {
                candidates.push(format!("{stem}.cts"));
            }
        }
        _ => {}
    }
    candidates
}

fn suggest_input(root: &Path, resolved: &str) -> String {
    if resolved.starts_with("..") {
        return resolved.to_owned();
    }
    for candidate in resolution_candidates(resolved) {
        if root.join(&candidate).exists() {
            return candidate;
        }
    }
    resolved.to_owned()
}

struct BuildScope {
    includes: GlobSet,
    excludes: GlobSet,
    explicit_files: BTreeSet<PathBuf>,
}

impl BuildScope {
    fn from_web_dir(web_root: &Path) -> Result<Self> {
        let mut include_builder = GlobSetBuilder::new();
        let mut exclude_builder = GlobSetBuilder::new();
        let mut explicit_files = BTreeSet::new();

        add_glob(&mut include_builder, "vite.config.*")?;
        add_glob(&mut include_builder, "src/**/*.css")?;

        let (tsconfigs, scripts) = read_build_scripts(web_root)?;
        explicit_files.extend(scripts);

        let mut loaded_any_tsconfig = false;
        for tsconfig_rel in tsconfigs {
            let tsconfig_path = web_root.join(&tsconfig_rel);
            if !tsconfig_path.is_file() {
                continue;
            }
            loaded_any_tsconfig = true;
            let base_dir = tsconfig_rel.parent().unwrap_or_else(|| Path::new(""));
            load_tsconfig(
                &tsconfig_path,
                base_dir,
                &mut include_builder,
                &mut exclude_builder,
            )?;
        }

        if !loaded_any_tsconfig {
            for default_pattern in ["src/**", "csp/**", "*.config.ts"] {
                add_glob(&mut include_builder, default_pattern)?;
            }
        }

        Ok(Self {
            includes: include_builder.build()?,
            excludes: exclude_builder.build()?,
            explicit_files,
        })
    }

    fn includes(&self, rel_to_web: &Path) -> bool {
        if self.explicit_files.contains(rel_to_web) {
            return true;
        }
        self.includes.is_match(rel_to_web) && !self.excludes.is_match(rel_to_web)
    }
}

fn read_build_scripts(web_root: &Path) -> Result<(Vec<PathBuf>, Vec<PathBuf>)> {
    let mut tsconfigs = vec![PathBuf::from("tsconfig.json")];
    let mut scripts = Vec::new();
    let package_path = web_root.join("package.json");
    let source = match fs::read_to_string(&package_path) {
        Ok(source) => source,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok((tsconfigs, scripts)),
        Err(error) => {
            return Err(error)
                .with_context(|| format!("failed to read {}", package_path.display()));
        }
    };
    let parsed: serde_json::Value = serde_json::from_str(&source)
        .with_context(|| format!("invalid {}", package_path.display()))?;
    let Some(script_table) = parsed.get("scripts").and_then(serde_json::Value::as_object) else {
        return Ok((tsconfigs, scripts));
    };
    let Some(build) = script_table
        .get("build")
        .and_then(serde_json::Value::as_str)
    else {
        return Ok((tsconfigs, scripts));
    };

    let mut commands = vec![build.to_owned()];
    let mut visited = BTreeSet::new();
    let mut index = 0;
    while let Some(command) = commands.get(index).cloned() {
        index += 1;
        let tokens: Vec<&str> = command.split_whitespace().collect();
        for (pos, token) in tokens.iter().enumerate() {
            if (*token == "-p" || *token == "--project")
                && let Some(project) = tokens.get(pos + 1)
            {
                let path = PathBuf::from(project);
                if !tsconfigs.contains(&path) {
                    tsconfigs.push(path);
                }
            }
            if *token == "node"
                && let Some(script) = tokens.get(pos + 1)
                && !script.starts_with('-')
            {
                scripts.push(PathBuf::from(script));
            }
            if *token == "run"
                && pos > 0
                && tokens
                    .get(pos - 1)
                    .is_some_and(|prev| *prev == "pnpm" || *prev == "npm")
                && let Some(name) = tokens.get(pos + 1)
                && visited.insert((*name).to_owned())
                && let Some(nested) = script_table.get(*name).and_then(serde_json::Value::as_str)
            {
                commands.push(nested.to_owned());
            }
        }
    }

    Ok((tsconfigs, scripts))
}

fn load_tsconfig(
    path: &Path,
    base_dir: &Path,
    includes: &mut GlobSetBuilder,
    excludes: &mut GlobSetBuilder,
) -> Result<()> {
    let source =
        fs::read_to_string(path).with_context(|| format!("failed to read {}", path.display()))?;
    let parsed: serde_json::Value =
        serde_json::from_str(&source).with_context(|| format!("invalid {}", path.display()))?;

    if let Some(list) = parsed.get("include").and_then(serde_json::Value::as_array) {
        for entry in list.iter().filter_map(serde_json::Value::as_str) {
            add_tsconfig_pattern(includes, base_dir, entry)?;
        }
    } else {
        add_tsconfig_pattern(includes, base_dir, ".")?;
    }

    if let Some(list) = parsed.get("exclude").and_then(serde_json::Value::as_array) {
        for entry in list.iter().filter_map(serde_json::Value::as_str) {
            add_tsconfig_pattern(excludes, base_dir, entry)?;
        }
    }
    Ok(())
}

fn add_tsconfig_pattern(builder: &mut GlobSetBuilder, base_dir: &Path, entry: &str) -> Result<()> {
    let trimmed = entry.trim_start_matches("./").trim_end_matches('/');
    let joined = if trimmed.is_empty() || trimmed == "." {
        base_dir.to_string_lossy().into_owned()
    } else if base_dir.as_os_str().is_empty() {
        trimmed.to_owned()
    } else {
        format!("{}/{trimmed}", base_dir.to_string_lossy())
    };

    if joined.is_empty() {
        add_glob(builder, "**")?;
    } else if joined.contains('*') || joined.contains('?') || joined.contains('[') {
        add_glob(builder, &joined)?;
    } else {
        add_glob(builder, &joined)?;
        add_glob(builder, &format!("{joined}/**"))?;
    }
    Ok(())
}

fn add_glob(builder: &mut GlobSetBuilder, pattern: &str) -> Result<()> {
    builder.add(Glob::new(pattern).with_context(|| format!("invalid glob `{pattern}`"))?);
    Ok(())
}

#[cfg(test)]
mod tests;
