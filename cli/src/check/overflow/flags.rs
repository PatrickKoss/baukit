//! Compiler flags and environment variables that turn the overflow checks off.

use std::{path::Path, sync::LazyLock};

use regex::Regex;

use crate::check::{comments, walk};

const SCRIPT_EXTENSIONS: &[&str] = &["sh", "bash", "mk", "yml", "yaml"];
const SCRIPT_NAMES: &[&str] = &["Makefile", "justfile", "Justfile", "mise.toml", ".envrc"];

static DISABLING: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r#"(?x)
        overflow-checks \s* = \s* ["'\\]* (?: off | no | n | false ) \b
        | CARGO_PROFILE_[A-Z0-9_]+_OVERFLOW_CHECKS
          ["']? [\s:=]+ (?: \{ \s* value \s* = \s* )? ["']? false \b"#,
    )
    .ok()
});

pub(super) fn reads(path: &Path) -> bool {
    let name = walk::file_name(path);
    let extension = name.rsplit_once('.').map(|(_, extension)| extension);
    is_cargo_config(path)
        || SCRIPT_NAMES.contains(&name)
        || name.contains("Dockerfile")
        || extension.is_some_and(|extension| SCRIPT_EXTENSIONS.contains(&extension))
        || comments::has_no_extension(path)
}

pub(super) fn is_cargo_config(path: &Path) -> bool {
    let in_cargo_dir = path
        .parent()
        .is_some_and(|parent| walk::file_name(parent) == ".cargo");
    in_cargo_dir && matches!(walk::file_name(path), "config" | "config.toml")
}

/// The numbers of the lines that turn the checks off. Comment lines do nothing.
pub(super) fn disabling_lines(source: &str) -> impl Iterator<Item = usize> + '_ {
    source
        .lines()
        .enumerate()
        .filter(|(_, line)| !line.trim_start().starts_with('#'))
        .filter(|(_, line)| {
            DISABLING
                .as_ref()
                .is_some_and(|pattern| pattern.is_match(line))
        })
        .map(|(index, _)| index + 1)
}
