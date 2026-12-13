use std::path::{Component, Path, PathBuf};

/// Local link targets in Markdown, inline and reference style, without anchors.
pub(in crate::check) fn link_targets(text: &str) -> Vec<&str> {
    let mut targets = Vec::new();
    for line in text.lines() {
        let mut rest = line;
        while let Some((_, after)) = rest.split_once("](") {
            let (target, remainder) = after.split_once(')').unwrap_or((after, ""));
            targets.push(target);
            rest = remainder;
        }
        if let Some(definition) = reference_definition(line) {
            targets.push(definition);
        }
    }
    targets.into_iter().filter_map(clean_target).collect()
}

fn reference_definition(line: &str) -> Option<&str> {
    let trimmed = line.trim_start();
    let (_, target) = trimmed.strip_prefix('[')?.split_once("]:")?;
    Some(target.trim())
}

fn clean_target(raw: &str) -> Option<&str> {
    let target = raw.trim().trim_start_matches('<');
    let target = target.split_whitespace().next()?;
    let target = target.trim_end_matches('>');
    let target = target.split('#').next()?;
    let external = target.contains("://") || target.starts_with("mailto:");
    (!target.is_empty() && !external).then_some(target)
}

/// Resolves `target` against the linking page's directory; `None` when it leaves the root.
pub(in crate::check) fn resolve(directory: &Path, target: &str) -> Option<String> {
    let mut resolved = PathBuf::new();
    let joined = if let Some(absolute) = target.strip_prefix('/') {
        PathBuf::from(absolute)
    } else {
        directory.join(target)
    };
    for component in joined.components() {
        match component {
            Component::Normal(part) => resolved.push(part),
            Component::ParentDir => {
                if !resolved.pop() {
                    return None;
                }
            }
            Component::CurDir | Component::RootDir | Component::Prefix(_) => {}
        }
    }
    Some(resolved.to_string_lossy().replace('\\', "/"))
}
