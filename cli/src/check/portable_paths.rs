use anyhow::Result;

use super::{CheckContext, Finding, Rule, relative, walk};

const NAME: &str = "portable-paths";
const RESERVED_DEVICES: &[&str] = &["CON", "PRN", "AUX", "NUL"];
const NUMBERED_DEVICES: &[&str] = &["COM", "LPT"];
const DEVICE_DIGITS: &[char] = &['1', '2', '3', '4', '5', '6', '7', '8', '9', '¹', '²', '³'];
const FORBIDDEN_CHARACTERS: &[char] = &['<', '>', ':', '"', '\\', '|', '?', '*'];

/// Fails on a path component that Windows or go-git cannot check out.
///
/// See <https://learn.microsoft.com/en-us/windows/win32/fileio/naming-a-file#naming-conventions>.
pub struct PortablePaths;

impl Rule for PortablePaths {
    fn name(&self) -> &'static str {
        NAME
    }

    fn run(&self, context: &CheckContext<'_>) -> Result<Vec<Finding>> {
        let mut paths = walk::files(context.root, |_| true)?;
        paths.extend(walk::symlinks(context.root)?);
        Ok(paths
            .iter()
            .filter_map(|path| check_path(&relative(context.root, path)))
            .collect())
    }
}

fn check_path(display: &str) -> Option<Finding> {
    display.split('/').find_map(|component| {
        component_problem(component).map(|reason| {
            Finding::error(
                NAME,
                display,
                format!("component `{component}` {reason}; Windows and go-git refuse to check it out, rename it"),
            )
        })
    })
}

fn component_problem(component: &str) -> Option<&'static str> {
    if is_reserved_device(component) {
        return Some("is a reserved Windows device name");
    }
    if component.ends_with(' ') || component.ends_with('.') {
        return Some("ends in a space or a dot");
    }
    if component
        .chars()
        .any(|character| FORBIDDEN_CHARACTERS.contains(&character) || character.is_control())
    {
        return Some("holds one of <>:\"\\|?* or a control character");
    }
    None
}

fn is_reserved_device(component: &str) -> bool {
    let stem = component
        .split('.')
        .next()
        .unwrap_or(component)
        .to_ascii_uppercase();
    if RESERVED_DEVICES.contains(&stem.as_str()) {
        return true;
    }
    NUMBERED_DEVICES.iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|rest| {
            let mut characters = rest.chars();
            characters
                .next()
                .is_some_and(|digit| DEVICE_DIGITS.contains(&digit))
                && characters.next().is_none()
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fails(display: &str) -> bool {
        check_path(display).is_some()
    }

    #[test]
    fn rejects_reserved_names_with_and_without_extension() {
        assert!(fails("rust/crates/baukit-http/src/nul.rs"));
        assert!(fails("src/NUL"));
        assert!(fails("src/Con.tar.gz"));
        assert!(fails("src/com1.txt"));
        assert!(fails("src/lpt9"));
        assert!(fails("src/COM¹.rs"));
    }

    #[test]
    fn rejects_a_reserved_directory_component() {
        let finding = check_path("docs/aux/readme.md").expect("aux is reserved");
        assert_eq!(finding.path.as_deref(), Some("docs/aux/readme.md"));
        assert!(
            finding
                .message
                .contains("`aux` is a reserved Windows device name")
        );
    }

    #[test]
    fn rejects_trailing_dots_spaces_and_forbidden_characters() {
        assert!(fails("notes./a.md"));
        assert!(fails("dir/file "));
        assert!(fails("dir/what?.md"));
        assert!(fails("dir/a:b"));
        assert!(fails("dir/tab\there"));
    }

    #[test]
    fn accepts_names_that_only_look_close() {
        for display in [
            "src/null.rs",
            "src/console.rs",
            "tests/nul_refusal.rs",
            "src/com10.rs",
            "src/com0.rs",
            "src/lpt.rs",
            "src/auxiliary/mod.rs",
            ".github/workflows/ci.yml",
        ] {
            assert!(!fails(display), "{display} should pass");
        }
    }

    #[test]
    fn passes_a_clean_tree() -> Result<()> {
        let root = tempfile::tempdir()?;
        std::fs::create_dir_all(root.path().join("src"))?;
        std::fs::write(root.path().join("src/null.rs"), "")?;
        std::fs::write(root.path().join("README.md"), "")?;
        let config = super::super::CheckConfig::default();
        let context = CheckContext {
            root: root.path(),
            config: &config,
            options: super::super::CheckOptions::default(),
        };
        assert!(PortablePaths.run(&context)?.is_empty());
        std::fs::write(root.path().join("src/nul.rs"), "")?;
        let findings = PortablePaths.run(&context)?;
        assert_eq!(findings.len(), 1);
        assert_eq!(
            findings.first().and_then(|f| f.path.as_deref()),
            Some("src/nul.rs")
        );
        Ok(())
    }
}
