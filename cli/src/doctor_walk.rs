use std::{
    collections::BTreeMap,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result};

/// Visits every regular file under `directory`, skipping dependency and build
/// output directories. Entries that other processes delete during the walk are
/// treated as gone.
pub(super) fn walk_product_tree(
    directory: &Path,
    visit: &mut dyn FnMut(&Path) -> Result<()>,
) -> Result<()> {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(error).with_context(|| format!("could not list {}", directory.display()));
        }
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("could not list {}", directory.display()));
            }
        };
        let path = entry.path();
        let kind = match entry.file_type() {
            Ok(kind) => kind,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(error).with_context(|| format!("could not inspect {}", path.display()));
            }
        };
        if kind.is_dir() {
            if !skipped_directory(&path)? {
                walk_product_tree(&path, visit)?;
            }
        } else if kind.is_file() {
            visit(&path)?;
        }
    }
    Ok(())
}

/// Reads a file found by a walk; `None` when it vanished since it was listed.
pub(super) fn read_walked(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("could not read {}", path.display())),
    }
}

pub(super) fn read_text(path: impl AsRef<Path>) -> Result<String> {
    let path = path.as_ref();
    fs::read_to_string(path).with_context(|| format!("could not read {}", path.display()))
}

fn skipped_directory(path: &Path) -> Result<bool> {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return Ok(false);
    };
    if is_work_folder(name) {
        return Ok(!holds_committed_files(path)?);
    }
    Ok(excluded_directory(name) || (name == "build" && is_native_build_output(path)))
}

pub(super) fn in_skipped_directory(
    directory: &Path,
    path: &Path,
    skipped: &mut BTreeMap<PathBuf, bool>,
) -> Result<bool> {
    let parents = path.strip_prefix(directory)?.ancestors().skip(1);
    for parent in parents.filter(|parent| *parent != Path::new("")) {
        let answer = match skipped.get(parent) {
            Some(answer) => *answer,
            None => {
                let answer = skipped_directory(&directory.join(parent))?;
                skipped.insert(parent.to_owned(), answer);
                answer
            }
        };
        if answer {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Folders that the gate and the mutation runs fill, with copies of the product among others.
fn is_work_folder(name: &str) -> bool {
    matches!(name, ".mutants" | ".stryker-tmp" | ".tools" | ".traces")
}

/// Asks the repository around `directory`, since a copy of the product can be one of its own.
fn holds_committed_files(directory: &Path) -> Result<bool> {
    let (Some(parent), Some(name)) = (directory.parent(), directory.file_name()) else {
        return Ok(false);
    };
    let listed = Command::new("git")
        .arg("-C")
        .arg(parent)
        .args(["ls-files", "-z", "--cached", "--"])
        .arg(name)
        .output();
    match listed {
        Ok(output) => Ok(output.status.success() && !output.stdout.is_empty()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).context("could not ask Git for committed files"),
    }
}

fn is_native_build_output(path: &Path) -> bool {
    let Some(parent) = path.parent() else {
        return false;
    };
    parent.join("build.gradle").is_file()
        || parent.join("build.gradle.kts").is_file()
        || parent
            .file_name()
            .is_some_and(|name| name == "android" || name == "ios")
}

fn excluded_directory(name: &str) -> bool {
    name.starts_with("maestro-debug")
        || matches!(
            name,
            "target"
                | "node_modules"
                | ".git"
                | "__pycache__"
                | ".generated-fixture"
                | ".playwright-browsers"
                | "dist"
                | "coverage"
                | ".expo"
                | ".qa"
                | ".quality-gate"
                | ".ci-gate"
                | ".gradle"
                | ".cxx"
                | ".turbo"
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doctor_layout::{files, product_files};

    #[test]
    fn walks_skip_generated_build_output() -> Result<()> {
        let root = tempfile::tempdir()?;
        for directory in [
            "mobile/android/build",
            "mobile/android/app/build",
            "mobile/.expo",
            "mobile/.qa",
            "mobile/maestro-debug-1",
            ".quality-gate",
            "scripts/build",
        ] {
            fs::create_dir_all(root.path().join(directory))?;
            fs::write(root.path().join(directory).join("file.sh"), "")?;
        }
        fs::write(root.path().join("mobile/android/app/build.gradle"), "")?;
        assert_eq!(
            product_files(root.path(), "sh")?,
            vec![root.path().join("scripts/build/file.sh")]
        );
        Ok(())
    }

    #[test]
    fn a_work_folder_is_read_only_when_it_holds_a_committed_file() -> Result<()> {
        let root = tempfile::tempdir()?;
        let script = root.path().join("mobile/.tools/helper/run.sh");
        fs::create_dir_all(root.path().join("mobile/.tools/helper"))?;
        fs::write(&script, "")?;
        let git = |arguments: &[&str]| {
            Command::new("git")
                .arg("-C")
                .arg(root.path())
                .args(arguments)
                .output()
        };
        assert!(git(&["init", "--quiet"])?.status.success());
        assert!(files(root.path(), "sh")?.is_empty());
        assert!(product_files(root.path(), "sh")?.is_empty());

        assert!(git(&["add", "mobile"])?.status.success());
        assert_eq!(files(root.path(), "sh")?, vec![script.clone()]);
        assert_eq!(product_files(root.path(), "sh")?, vec![script]);
        Ok(())
    }

    #[test]
    fn walks_treat_entries_removed_mid_walk_as_gone() -> Result<()> {
        let root = tempfile::tempdir()?;
        for name in ["a", "b", "c"] {
            fs::create_dir(root.path().join(name))?;
            fs::write(root.path().join(name).join("inner.txt"), "x")?;
            fs::write(root.path().join(format!("{name}.txt")), "x")?;
        }
        let mut visited = 0;
        walk_product_tree(root.path(), &mut |path| {
            visited += 1;
            for name in ["a", "b", "c"] {
                let _ = fs::remove_dir_all(root.path().join(name));
                let _ = fs::remove_file(root.path().join(format!("{name}.txt")));
            }
            assert_eq!(read_walked(path)?, None);
            Ok(())
        })?;
        assert!(visited >= 1);
        assert_eq!(read_walked(&root.path().join("b.txt"))?, None);
        Ok(())
    }

    #[test]
    fn io_errors_name_the_path() {
        let missing = Path::new("/nonexistent/baukit/doctor/file.toml");
        let error = read_text(missing).err().map(|error| format!("{error:#}"));
        assert!(
            error
                .as_deref()
                .is_some_and(|message| message.contains("/nonexistent/baukit/doctor/file.toml")),
            "{error:?}"
        );
        let mut file_as_directory =
            tempfile::NamedTempFile::new().map(|file| file.into_temp_path());
        let Ok(path) = file_as_directory.as_mut() else {
            return;
        };
        let error = walk_product_tree(path, &mut |_| Ok(()))
            .err()
            .map(|error| format!("{error:#}"));
        assert!(
            error
                .as_deref()
                .is_some_and(|message| message.contains(&path.display().to_string())),
            "{error:?}"
        );
    }
}
