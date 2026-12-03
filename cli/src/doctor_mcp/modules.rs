use std::path::{Component, Path};

use anyhow::Result;

use crate::doctor_layout::{self, RustCrate};

/// Module path of `path` inside `krate`, from the `name.rs` / `name/mod.rs` layout under the
/// crate root directory. `None` when the file is not reachable through `mod` declarations.
pub(super) fn module_path(krate: &RustCrate, path: &Path) -> Result<Option<Vec<String>>> {
    let Some(directory) = krate.library.parent() else {
        return Ok(None);
    };
    if is_root(krate, path) {
        return Ok(Some(Vec::new()));
    }
    let Ok(relative) = path
        .with_extension("")
        .strip_prefix(directory)
        .map(Path::to_path_buf)
    else {
        return Ok(None);
    };
    let Some(mut segments) = relative
        .components()
        .map(|component| match component {
            Component::Normal(part) => part.to_str().map(str::to_owned),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()
    else {
        return Ok(None);
    };
    if segments.last().is_some_and(|last| last == "mod") {
        segments.pop();
    }
    if segments.first().is_some_and(|first| first == "bin") || segments.is_empty() {
        return Ok(None);
    }
    let mut parent: &[String] = &[];
    for name in &segments {
        if !declared(krate, directory, parent, name)? {
            return Ok(None);
        }
        parent = segments.get(..=parent.len()).unwrap_or_default();
    }
    Ok(Some(segments))
}

fn is_root(krate: &RustCrate, path: &Path) -> bool {
    path == krate.library
        || krate
            .library
            .parent()
            .is_some_and(|directory| path == directory.join("main.rs"))
}

fn declared(krate: &RustCrate, directory: &Path, parent: &[String], name: &str) -> Result<bool> {
    let candidates = if parent.is_empty() {
        vec![krate.library.clone(), directory.join("main.rs")]
    } else {
        let base = parent
            .iter()
            .fold(directory.to_path_buf(), |base, part| base.join(part));
        vec![base.with_extension("rs"), base.join("mod.rs")]
    };
    for candidate in candidates.iter().filter(|candidate| candidate.is_file()) {
        let code = doctor_layout::symbols(&doctor_layout::read_text(candidate)?, true)
            .split_whitespace()
            .collect::<String>();
        if declares_module(&code, name) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn declares_module(code: &str, name: &str) -> bool {
    let declaration = format!("mod{name};");
    code.match_indices(&declaration).any(|(index, _)| {
        let prefix = &code[..index];
        prefix.is_empty() || prefix.ends_with([';', '}', ')', ']']) || prefix.ends_with("pub")
    })
}

/// Every spelling a function in module `caller` can use to call `name` defined in `target`.
pub(super) fn call_paths(caller: &[String], target: &[String], name: &str) -> Vec<String> {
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

    #[test]
    fn module_path_follows_mod_declarations_from_the_crate_root() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let src = directory.path().join("src");
        fs::create_dir_all(src.join("compose"))?;
        fs::write(src.join("lib.rs"), "pub mod compose;\nmod other;\n")?;
        fs::write(src.join("compose/mod.rs"), "pub(crate) mod mcp;\n")?;
        fs::write(src.join("compose/mcp.rs"), "")?;
        fs::write(src.join("compose/orphan.rs"), "")?;
        fs::write(src.join("other.rs"), "")?;
        fs::write(src.join("unlinked.rs"), "")?;
        let krate = RustCrate {
            manifest: directory.path().join("Cargo.toml"),
            name: "shop-bin".to_owned(),
            library: src.join("lib.rs"),
            sources: Vec::new(),
            tests: Vec::new(),
        };
        assert_eq!(module_path(&krate, &src.join("lib.rs"))?, Some(Vec::new()));
        assert_eq!(
            module_path(&krate, &src.join("compose/mcp.rs"))?,
            Some(segments("compose::mcp"))
        );
        assert_eq!(
            module_path(&krate, &src.join("compose/mod.rs"))?,
            Some(segments("compose"))
        );
        assert_eq!(
            module_path(&krate, &src.join("other.rs"))?,
            Some(segments("other"))
        );
        assert_eq!(module_path(&krate, &src.join("compose/orphan.rs"))?, None);
        assert_eq!(module_path(&krate, &src.join("unlinked.rs"))?, None);
        Ok(())
    }

    #[test]
    fn module_declarations_need_a_statement_boundary() {
        assert!(declares_module("pubmodcompose;", "compose"));
        assert!(declares_module("usex;pub(crate)modcompose;", "compose"));
        assert!(!declares_module("pubmodsub_modcompose;", "compose"));
        assert!(!declares_module("pubmodcompose{}", "compose"));
    }
}
