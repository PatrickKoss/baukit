//! `baukit architecture`: renders `docs/architecture.md` from the facts a product already
//! declares, and checks that the committed file matches a fresh render.

mod facts;
pub(crate) mod mermaid;
pub(crate) mod png;
mod render;
mod sources;
#[cfg(test)]
mod tests;

use std::{fs, io, path::Path};

use anyhow::{Context, Result};

pub use sources::{DiskFiles, ProductFiles, RenderedTree};

/// Where `baukit architecture` writes by default, relative to the product root.
pub const ARCHITECTURE_PATH: &str = "docs/architecture.md";

/// The command a product runs to refresh the file.
pub const RENDER_COMMAND: &str = "baukit architecture";

/// Renders the architecture description of the product whose files `files` reads.
///
/// # Errors
///
/// Fails when `baukit.toml` is missing or does not parse, or an input that exists does not parse.
pub fn render(files: &impl ProductFiles) -> Result<String> {
    let facts = facts::collect(files)?;
    Ok(render::document(&facts))
}

/// What a check of the committed file found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Drift {
    Current,
    Missing,
    Stale,
}

/// Compares the file at `out` under `root` with a fresh render.
///
/// # Errors
///
/// Fails like [`render`], or when the committed file cannot be read.
pub fn drift(root: &Path, out: &str) -> Result<Drift> {
    let expected = render(&DiskFiles::new(root))?;
    let path = root.join(out);
    match fs::read_to_string(&path) {
        Ok(actual) if actual == expected => Ok(Drift::Current),
        Ok(_) => Ok(Drift::Stale),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Drift::Missing),
        Err(error) => Err(error).with_context(|| format!("could not read {}", path.display())),
    }
}

/// Writes a fresh render to `out` under `root`, or with `check` only compares it.
///
/// Returns the report lines and whether the check failed.
///
/// # Errors
///
/// Fails like [`render`], or when the file cannot be read or written.
pub fn run(root: &Path, out: &str, check: bool) -> Result<(Vec<String>, bool)> {
    if check {
        return Ok(match drift(root, out)? {
            Drift::Current => (vec![format!("{out} is current")], false),
            drift => (vec![drift_message(out, &drift)], true),
        });
    }
    let content = render(&DiskFiles::new(root))?;
    let path = root.join(out);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("could not create {}", parent.display()))?;
    }
    fs::write(&path, content).with_context(|| format!("could not write {}", path.display()))?;
    Ok((vec![format!("wrote {out}")], false))
}

/// The finding text for a missing or stale file; it names the command that fixes it.
#[must_use]
pub fn drift_message(out: &str, drift: &Drift) -> String {
    let command = if out == ARCHITECTURE_PATH {
        RENDER_COMMAND.to_owned()
    } else {
        format!("{RENDER_COMMAND} --out {out}")
    };
    match drift {
        Drift::Current => format!("{out} is current"),
        Drift::Missing => format!("{out} is missing; run `{command}` and commit it"),
        Drift::Stale => format!(
            "{out} differs from what the product's files describe; run `{command}` and commit it"
        ),
    }
}
