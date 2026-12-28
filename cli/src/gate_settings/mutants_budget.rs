use std::path::{Component, Path};

use crate::Capabilities;

const BUILD_SECONDS: u16 = 900;
const FIRST_RUN_SECONDS: u16 = 300;
const LATER_SECONDS: u16 = 60;

/// The `[quality.mutants_budget_seconds]` table `scripts/mutants.py` reads, for strict backends.
pub(super) fn render_mutants_budget(capabilities: &Capabilities) -> String {
    if !capabilities.components.backend() {
        return String::new();
    }
    format!(
        "[quality.mutants_budget_seconds]\nbuild = {BUILD_SECONDS}\nfirst_run = {FIRST_RUN_SECONDS}\nlater = {LATER_SECONDS}\n\n"
    )
}

/// Reports each entry of `quality.mutants_first` that `scripts/mutants.py` would refuse.
pub(crate) fn validate_mutants_first(root: &Path, files: &[String], failures: &mut Vec<String>) {
    for file in files {
        let path = Path::new(file);
        let stays_inside = path
            .components()
            .all(|component| matches!(component, Component::Normal(_)));
        if !stays_inside || !path.starts_with("backend") || !root.join(path).is_file() {
            failures.push(format!(
                "quality.mutants_first: `{file}` is no file under backend/"
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::QualityManifest;

    #[test]
    fn mutants_first_names_files_of_the_backend() {
        let root = tempfile::tempdir().expect("temporary directory");
        for file in ["backend/crates/app/src/pricing.rs", "web/src/app.ts"] {
            let path = root.path().join(file);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("directories");
            std::fs::write(path, "").expect("file");
        }
        let quality: QualityManifest = toml::from_str(
            r#"mutants_first = [
                "backend/crates/app/src/pricing.rs",
                "backend/crates/app/src/gone.rs",
                "backend/crates",
                "backend/../web/src/app.ts",
                "web/src/app.ts",
            ]"#,
        )
        .expect("quality parses");
        let mut failures = Vec::new();
        validate_mutants_first(root.path(), &quality.mutants_first, &mut failures);
        assert_eq!(
            failures,
            [
                "backend/crates/app/src/gone.rs",
                "backend/crates",
                "backend/../web/src/app.ts",
                "web/src/app.ts",
            ]
            .map(|file| format!("quality.mutants_first: `{file}` is no file under backend/"))
        );
    }
}
