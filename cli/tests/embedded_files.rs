use std::{collections::BTreeSet, fs, path::Path, process::Command};

use anyhow::{Result, ensure};

use crate::embedded_dirs::{dir_expression, unignored_files};

fn write(root: &Path, path: &str, contents: &[u8]) -> Result<()> {
    let file = root.join(path);
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(file, contents)?;
    Ok(())
}

#[test]
fn ignored_folders_inside_an_embedded_directory_are_left_out() -> Result<()> {
    let repository = tempfile::tempdir()?;
    let root = repository.path();
    write(root, ".gitignore", b"**/__pycache__/**\nnode_modules/\n")?;
    write(root, "templates/common/web/.gitignore", b"dist/\n")?;
    write(root, "templates/common/.github/ci.yml", b"jobs\n")?;
    write(root, "templates/common/web/src/dist.ts", b"kept\n")?;
    write(root, "templates/other/file", b"another directory\n")?;
    for ignored in [
        "__pycache__/a.pyc",
        "web/dist/index.js",
        "web/node_modules/a/index.js",
    ] {
        write(root, &format!("templates/common/{ignored}"), &[0xff])?;
    }
    for cache in [".ruff_cache", "scripts/.pytest_cache"] {
        write(root, &format!("templates/common/{cache}/.gitignore"), b"*")?;
        write(root, &format!("templates/common/{cache}/entry"), &[0xff])?;
    }

    let files = unignored_files(root, "templates/common")?;

    assert_eq!(
        files,
        BTreeSet::from([".github/ci.yml", "web/.gitignore", "web/src/dist.ts"].map(Into::into))
    );
    Ok(())
}

#[test]
fn an_embedded_directory_without_files_is_an_error() -> Result<()> {
    let repository = tempfile::tempdir()?;

    let missing = unignored_files(repository.path(), "templates/renamed");

    assert!(missing.is_err_and(|error| error.to_string().contains("templates/renamed")));
    Ok(())
}

#[test]
fn a_directory_becomes_nested_entries_with_paths_from_its_root() -> Result<()> {
    let files = BTreeSet::from(["a.txt", "b/c/d.txt"].map(Into::into));

    let source = dir_expression(Path::new("/repo"), &files)?;

    assert_eq!(
        source,
        concat!(
            r#"Dir::new("", &[DirEntry::File(File::new("a.txt", include_bytes!("/repo/a.txt"))),"#,
            r#"DirEntry::Dir(Dir::new("b", &[DirEntry::Dir(Dir::new("b/c", &["#,
            r#"DirEntry::File(File::new("b/c/d.txt", include_bytes!("/repo/b/c/d.txt"))),])),])),])"#
        )
    );
    Ok(())
}

#[test]
fn the_templates_are_the_files_git_does_not_ignore() -> Result<()> {
    let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let fallback_git_dir = if repository.join(".git").exists() {
        None
    } else {
        let dir = tempfile::tempdir()?;
        let init = Command::new("git")
            .args(["init", "--bare", "-q"])
            .arg(dir.path())
            .output()?;
        ensure!(init.status.success(), "git init --bare failed");
        Some(dir)
    };
    for directory in ["templates/common", "templates/web", "templates/mobile"] {
        let mut command = Command::new("git");
        if let Some(git_dir) = &fallback_git_dir {
            command
                .arg("--git-dir")
                .arg(git_dir.path())
                .arg("--work-tree")
                .arg(&repository);
        }
        let listed = command
            .args(["-c", "core.excludesFile=/dev/null", "ls-files", "-z"])
            .args(["--cached", "--others", "--exclude-per-directory=.gitignore"])
            .current_dir(repository.join(directory))
            .output()?;
        ensure!(listed.status.success(), "git ls-files failed");
        let listed: BTreeSet<_> = String::from_utf8(listed.stdout)?
            .split_terminator('\0')
            .map(Into::into)
            .filter(|path: &std::path::PathBuf| repository.join(directory).join(path).is_file())
            .collect();

        assert_eq!(unignored_files(&repository, directory)?, listed);
    }
    Ok(())
}
