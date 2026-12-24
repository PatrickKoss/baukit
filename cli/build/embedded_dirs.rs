use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    io,
    path::{Path, PathBuf},
};

use ignore::WalkBuilder;

/// The files under `directory` that the `.gitignore` files of `repository` do not exclude,
/// relative to `directory`.
pub fn unignored_files(repository: &Path, directory: &str) -> io::Result<BTreeSet<PathBuf>> {
    let embedded = repository.join(directory);
    let wanted = embedded.clone();
    let walk = WalkBuilder::new(repository)
        .standard_filters(false)
        .git_ignore(true)
        .require_git(false)
        .filter_entry(move |entry| {
            entry.path().starts_with(&wanted) || wanted.starts_with(entry.path())
        })
        .build();
    let mut files = BTreeSet::new();
    for entry in walk {
        let entry = entry.map_err(io::Error::other)?;
        if let Ok(relative) = entry.path().strip_prefix(&embedded)
            && entry.path().is_file()
        {
            files.insert(relative.to_path_buf());
        }
    }
    if files.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("{} has no files to embed", embedded.display()),
        ));
    }
    Ok(files)
}

/// The Rust expression of an `include_dir::Dir` that holds `files` of `root`.
pub fn dir_expression(root: &Path, files: &BTreeSet<PathBuf>) -> io::Result<String> {
    let mut source = String::new();
    write_dir(&mut source, root, Path::new(""), files).map_err(io::Error::other)?;
    Ok(source)
}

fn write_dir(
    source: &mut String,
    root: &Path,
    directory: &Path,
    files: &BTreeSet<PathBuf>,
) -> std::fmt::Result {
    write!(source, "Dir::new({:?}, &[", directory.to_string_lossy())?;
    let mut children: BTreeMap<PathBuf, BTreeSet<PathBuf>> = BTreeMap::new();
    for file in files {
        let Some(name) = file
            .strip_prefix(directory)
            .ok()
            .and_then(|below| below.components().next())
        else {
            continue;
        };
        children
            .entry(directory.join(name))
            .or_default()
            .insert(file.clone());
    }
    for (child, below) in children {
        if below.contains(&child) {
            write!(
                source,
                "DirEntry::File(File::new({:?}, include_bytes!({:?}))),",
                child.to_string_lossy(),
                root.join(&child).to_string_lossy()
            )?;
        } else {
            source.push_str("DirEntry::Dir(");
            write_dir(source, root, &child, &below)?;
            source.push_str("),");
        }
    }
    source.push_str("])");
    Ok(())
}
