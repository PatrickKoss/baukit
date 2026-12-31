use std::{
    path::{Component, Path, PathBuf},
    sync::LazyLock,
};

use anyhow::Result;
use regex::Regex;

use crate::{
    doctor_layout::{self, RustCrate},
    identity,
    rust_paths::Imports,
};

static DECLARATION: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| {
    Regex::new(
        r"(?P<attributes>(?:#\s*\[[^\]]*\]\s*)*)(?:\bpub\s*(?:\([^)]*\)\s*)?)?\bmod\s+(?P<name>\w+)\s*;",
    )
});
static PATH_ATTRIBUTE: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r#"#\s*\[\s*path\s*=\s*"(?P<path>[^"]+)"\s*\]"#));
static TEST_ATTRIBUTE: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r"#\s*\[\s*cfg\s*\(\s*test\s*\)\s*\]"));

/// A file of a crate and its place in the module tree of one Cargo target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Module {
    /// The root file of the library or binary: `crate::` starts there.
    pub root: PathBuf,
    pub file: PathBuf,
    pub path: Vec<String>,
    /// Where rustc looks for the modules that the file declares:
    /// <https://doc.rust-lang.org/reference/items/modules.html#module-source-filenames>
    directory: PathBuf,
}

/// The modules of the library and of each binary of `krate`, reached through `mod` declarations. A
/// file that two targets declare is listed once for each.
pub(super) fn modules(krate: &RustCrate) -> Result<Vec<Module>> {
    let mut found: Vec<Module> = Vec::new();
    let mut pending = roots(krate)
        .map(|root| Module {
            root: root.clone(),
            file: root.clone(),
            path: Vec::new(),
            directory: root.with_file_name(""),
        })
        .collect::<Vec<_>>();
    while let Some(module) = pending.pop() {
        if !module.file.is_file()
            || found
                .iter()
                .any(|known| known.root == module.root && known.file == module.file)
        {
            continue;
        }
        pending.extend(children(&module)?);
        found.push(module);
    }
    found.sort_by(|one, other| (&one.root, &one.path).cmp(&(&other.root, &other.path)));
    Ok(found)
}

fn roots(krate: &RustCrate) -> impl Iterator<Item = &PathBuf> {
    krate.sources.iter().filter(|file| {
        **file == krate.library
            || krate
                .library
                .parent()
                .is_some_and(|source| is_binary_root(source, file))
    })
}

/// Whether `file` is `main.rs`, `bin/name.rs` or `bin/name/main.rs` below the source directory:
/// <https://doc.rust-lang.org/cargo/reference/cargo-targets.html#target-auto-discovery>
fn is_binary_root(source: &Path, file: &Path) -> bool {
    let binaries = source.join("bin");
    let parent = file.parent();
    let is_main = file.file_name().is_some_and(|name| name == "main.rs");
    parent == Some(binaries.as_path())
        || (is_main
            && (parent == Some(source)
                || parent.and_then(Path::parent) == Some(binaries.as_path())))
}

fn children(module: &Module) -> Result<Vec<Module>> {
    let source = identity::uncommented(&doctor_layout::read_text(&module.file)?, true);
    let mut children = Vec::new();
    for (name, relocated) in declarations(&source)? {
        let path = [module.path.as_slice(), &[name.to_owned()]].concat();
        let inner = module.directory.join(name);
        let places = match relocated {
            Some(relative) => {
                let file = without_parents(&module.file.with_file_name(relative));
                let directory = file.with_file_name("");
                vec![(file, directory)]
            }
            None => vec![
                (module.directory.join(format!("{name}.rs")), inner.clone()),
                (inner.join("mod.rs"), inner),
            ],
        };
        children.extend(places.into_iter().map(|(file, directory)| Module {
            root: module.root.clone(),
            file,
            path: path.clone(),
            directory,
        }));
    }
    Ok(children)
}

/// `path` with each `..` resolved, as the source files of the crate are listed.
fn without_parents(path: &Path) -> PathBuf {
    let mut resolved = PathBuf::new();
    for component in path.components() {
        if component == Component::ParentDir {
            resolved.pop();
        } else {
            resolved.push(component);
        }
    }
    resolved
}

/// Name and `#[path]` of each `mod name;` in `source`, whose comments are blanked, without the
/// modules of the tests.
fn declarations(source: &str) -> Result<Vec<(&str, Option<&str>)>> {
    let declaration = DECLARATION.as_ref().map_err(Clone::clone)?;
    let relocation = PATH_ATTRIBUTE.as_ref().map_err(Clone::clone)?;
    let test = TEST_ATTRIBUTE.as_ref().map_err(Clone::clone)?;
    Ok(declaration
        .captures_iter(source)
        .filter_map(|found| {
            let attributes = found.name("attributes")?.as_str();
            if test.is_match(attributes) {
                return None;
            }
            let path = relocation
                .captures(attributes)
                .and_then(|attribute| attribute.name("path"))
                .map(|path| path.as_str());
            Some((found.name("name")?.as_str(), path))
        })
        .collect())
}

/// Every spelling a function in module `caller` can use to call `name` defined in `target`.
fn call_paths(caller: &[String], target: &[String], name: &str) -> Vec<String> {
    let join = |prefix: &str, segments: &[String]| {
        let mut parts = vec![prefix.to_owned()];
        parts.extend(segments.iter().cloned());
        parts.push(name.to_owned());
        parts.retain(|part| !part.is_empty());
        parts.join("::")
    };
    let mut paths = vec![join("crate", target)];
    if let Some(relative) = target.strip_prefix(caller) {
        paths.push(join("", relative));
        paths.push(join("self", relative));
    }
    for up in 1..=caller.len() {
        let base = caller.get(..caller.len() - up).unwrap_or_default();
        if let Some(relative) = target.strip_prefix(base) {
            paths.push(join(&vec!["super"; up].join("::"), relative));
        }
    }
    paths
}

/// A module that may call a function of module `target`.
pub(super) struct Caller<'a> {
    pub module: &'a Module,
    pub target: &'a Module,
    pub library: &'a Path,
    pub crate_name: &'a str,
}

impl Caller<'_> {
    /// Every spelling that calls function `name` of the target, through `imports` or without them.
    pub(super) fn calls(&self, imports: &Imports, name: &str) -> Vec<String> {
        let mut calls = if self.module.root == self.target.root {
            call_paths(&self.module.path, &self.target.path, name)
        } else {
            Vec::new()
        };
        calls.extend(self.import_paths(imports, name));
        calls
    }

    /// Call spellings for `name` of the target that go through `imports`.
    fn import_paths(&self, imports: &Imports, name: &str) -> Vec<String> {
        let full = [self.target.path.as_slice(), &[name.to_owned()]].concat();
        imports
            .names
            .iter()
            .filter_map(|(alias, path)| {
                let resolved = self.in_target_root(path)?;
                let rest = full.strip_prefix(resolved.as_slice())?;
                Some([std::slice::from_ref(alias), rest].concat().join("::"))
            })
            .collect()
    }

    /// Whether glob import `glob` brings the target or one of its parents into scope.
    pub(super) fn glob_reaches(&self, glob: &[String]) -> bool {
        self.in_target_root(glob)
            .is_some_and(|resolved| self.target.path.starts_with(&resolved))
    }

    /// Module path that `path`, written in the calling module, has below the root of the target.
    /// `None` when it points into another Cargo target, such as from a binary into the library.
    fn in_target_root(&self, path: &[String]) -> Option<Vec<String>> {
        let (first, rest) = path.split_first()?;
        if first == self.crate_name {
            return (self.target.root == self.library).then(|| rest.to_vec());
        }
        if self.module.root != self.target.root {
            return None;
        }
        let caller = self.module.path.as_slice();
        match first.as_str() {
            "crate" => Some(rest.to_vec()),
            "self" => Some([caller, rest].concat()),
            "super" => {
                let mut base = caller.to_vec();
                let mut rest = path;
                while let Some((first, tail)) = rest.split_first()
                    && first == "super"
                {
                    base.pop()?;
                    rest = tail;
                }
                Some([base.as_slice(), rest].concat())
            }
            _ => Some([caller, path].concat()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn segments(path: &str) -> Vec<String> {
        path.split("::")
            .filter(|part| !part.is_empty())
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn call_paths_cover_crate_self_super_and_relative_spellings() {
        let target = segments("compose::mcp");
        assert_eq!(
            call_paths(&[], &target, "router"),
            [
                "crate::compose::mcp::router",
                "compose::mcp::router",
                "self::compose::mcp::router"
            ]
        );
        assert_eq!(
            call_paths(&segments("compose::wiring"), &target, "router"),
            [
                "crate::compose::mcp::router",
                "super::mcp::router",
                "super::super::compose::mcp::router"
            ]
        );
        assert_eq!(
            call_paths(&target, &target, "router"),
            [
                "crate::compose::mcp::router",
                "router",
                "self::router",
                "super::mcp::router",
                "super::super::compose::mcp::router"
            ]
        );
    }

    fn module(root: &str, path: &str) -> Module {
        Module {
            root: root.into(),
            file: PathBuf::new(),
            path: segments(path),
            directory: PathBuf::new(),
        }
    }

    fn caller<'a>(module: &'a Module, target: &'a Module) -> Caller<'a> {
        Caller {
            module,
            target,
            library: Path::new("lib.rs"),
            crate_name: "shop_bin",
        }
    }

    #[test]
    fn import_paths_resolve_crate_self_super_relative_grouped_and_renamed_items() {
        let imports = Imports::parse(
            "use crate::compose::mcp;\nuse super::compose::{mcp::router as mount};\nuse self::nested::helper;\nuse shop_bin::compose as wiring;\nuse compose::mcp as relative;\nuse crate::other::router;",
        );
        let target = module("lib.rs", "compose::mcp");
        for (root, path, expected) in [
            (
                "lib.rs",
                "api",
                ["mcp::router", "mount", "wiring::mcp::router"].as_slice(),
            ),
            (
                "lib.rs",
                "",
                &["mcp::router", "wiring::mcp::router", "relative::router"],
            ),
            ("bin/api.rs", "", &["wiring::mcp::router"]),
        ] {
            assert_eq!(
                caller(&module(root, path), &target).import_paths(&imports, "router"),
                expected,
                "{root} {path}"
            );
        }
    }

    #[test]
    fn a_binary_calls_the_library_by_name_and_never_the_other_way_round() {
        let imports =
            Imports::parse("use shop_bin::compose::mcp;\nuse crate::compose::mcp as own;");
        let library = module("lib.rs", "compose::mcp");
        let binary = module("bin/api.rs", "compose::mcp");
        assert_eq!(
            caller(&module("bin/api.rs", ""), &library).calls(&imports, "router"),
            ["mcp::router"]
        );
        assert_eq!(
            caller(&module("lib.rs", ""), &binary).calls(&imports, "router"),
            Vec::<String>::new()
        );
    }

    #[test]
    fn glob_imports_reach_the_target_module_or_its_parents() {
        let target = module("lib.rs", "compose::mcp");
        for (root, path, glob, reaches) in [
            ("lib.rs", "", "crate::compose::mcp", true),
            ("lib.rs", "api", "super::compose", true),
            ("bin/api.rs", "", "shop_bin::compose", true),
            ("bin/api.rs", "", "crate::compose", false),
            ("lib.rs", "", "crate::other", false),
            ("lib.rs", "", "super", false),
        ] {
            assert_eq!(
                caller(&module(root, path), &target).glob_reaches(&segments(glob)),
                reaches,
                "{root} {path} {glob}"
            );
        }
    }

    #[test]
    fn modules_follow_the_declarations_of_the_library_and_of_each_binary() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let src = directory.path().join("src");
        let files = [
            ("lib.rs", "pub mod compose;\nmod other;\n// mod unlinked;\n"),
            (
                "compose/mod.rs",
                "pub(crate) mod mcp;\n#[cfg(test)]\nmod tests;\n",
            ),
            ("compose/mcp.rs", ""),
            ("compose/orphan.rs", ""),
            ("compose/tests.rs", ""),
            ("other.rs", "mod nested;\n"),
            ("other/nested.rs", ""),
            ("unlinked.rs", ""),
            (
                "bin/api.rs",
                "#[cfg(unix)]\n#[path = \"api/wiring.rs\"]\nmod wiring;\n#[path = \"../other.rs\"]\nmod shared;\n",
            ),
            ("bin/api/wiring.rs", "mod mcp;\n"),
            ("bin/api/mcp.rs", ""),
            ("bin/worker/main.rs", "mod jobs;\nmod missing;\n"),
            (
                "bin/worker/jobs/mod.rs",
                "#[path = \"../main.rs\"]\nmod again;\n",
            ),
        ];
        let mut sources = Vec::new();
        for (name, text) in files {
            let file = src.join(name);
            fs::create_dir_all(file.with_file_name(""))?;
            fs::write(&file, text)?;
            sources.push(file);
        }
        let krate = RustCrate {
            manifest: directory.path().join("Cargo.toml"),
            name: "shop-bin".to_owned(),
            library: src.join("lib.rs"),
            sources,
            tests: Vec::new(),
        };
        let mut found = modules(&krate)?
            .iter()
            .map(|module| {
                Ok(format!(
                    "{} {} {}",
                    module.root.strip_prefix(&src)?.display(),
                    module.file.strip_prefix(&src)?.display(),
                    module.path.join("::")
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        found.sort();
        assert_eq!(
            found,
            [
                "bin/api.rs bin/api.rs ",
                "bin/api.rs bin/api/mcp.rs wiring::mcp",
                "bin/api.rs bin/api/wiring.rs wiring",
                "bin/api.rs other.rs shared",
                "bin/worker/main.rs bin/worker/jobs/mod.rs jobs",
                "bin/worker/main.rs bin/worker/main.rs ",
                "lib.rs compose/mcp.rs compose::mcp",
                "lib.rs compose/mod.rs compose",
                "lib.rs lib.rs ",
                "lib.rs other.rs other",
                "lib.rs other/nested.rs other::nested",
            ]
        );
        Ok(())
    }
}
