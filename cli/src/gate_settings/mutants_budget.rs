use std::path::{Component, Path};

use toml::Value;

use crate::{Capabilities, QualityManifest};

const BUILD_SECONDS: u16 = 900;
const FIRST_RUN_SECONDS: u16 = 300;
const LATER_SECONDS: u16 = 60;
const BUDGETS: [&str; 3] = ["build", "first_run", "later"];

/// The `[quality.mutants_budget_seconds]` table `scripts/mutants.py` reads, for strict backends.
pub(super) fn render_mutants_budget(capabilities: &Capabilities) -> String {
    if !capabilities.components.backend() {
        return String::new();
    }
    format!(
        "[quality.mutants_budget_seconds]\nbuild = {BUILD_SECONDS}\nfirst_run = {FIRST_RUN_SECONDS}\nlater = {LATER_SECONDS}\n\n"
    )
}

/// Reports each setting of the mutation runs that `scripts/mutants.py` would refuse.
pub(crate) fn validate_mutants(root: &Path, quality: &QualityManifest, failures: &mut Vec<String>) {
    validate_first(root, &quality.mutants_first, failures);
    if let Some(budgets) = &quality.mutants_budget_seconds {
        validate_budgets(budgets, failures);
    }
    if let Some(fixtures) = &quality.mutants_fixtures {
        validate_fixtures(fixtures, failures);
    }
}

fn validate_budgets(budgets: &Value, failures: &mut Vec<String>) {
    let table = budgets
        .as_table()
        .filter(|table| table.keys().all(|name| BUDGETS.contains(&name.as_str())));
    let Some(table) = table else {
        failures.push(format!(
            "quality.mutants_budget_seconds takes only {}",
            BUDGETS.join(", ")
        ));
        return;
    };
    for (name, seconds) in table {
        if seconds.as_integer().is_none_or(|seconds| seconds < 1) {
            failures.push(format!(
                "quality.mutants_budget_seconds.{name} must be a positive integer"
            ));
        }
    }
}

fn validate_fixtures(fixtures: &Value, failures: &mut Vec<String>) {
    let Some(fixtures) = fixtures.as_table() else {
        failures.push("quality.mutants_fixtures must be a table of holder commands".to_owned());
        return;
    };
    for (name, command) in fixtures {
        if !is_command(command) {
            failures.push(format!(
                "quality.mutants_fixtures.{name} must be an array of strings that starts with a program"
            ));
        }
    }
}

fn is_command(value: &Value) -> bool {
    let Some([program, arguments @ ..]) = value.as_array().map(Vec::as_slice) else {
        return false;
    };
    program.as_str().is_some_and(|program| !program.is_empty())
        && arguments.iter().all(Value::is_str)
}

fn validate_first(root: &Path, files: &[String], failures: &mut Vec<String>) {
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
        validate_mutants(root.path(), &quality, &mut failures);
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

    fn failures(settings: &str) -> Vec<String> {
        let quality: QualityManifest = toml::from_str(settings).expect("quality parses");
        let mut failures = Vec::new();
        validate_mutants(Path::new("."), &quality, &mut failures);
        failures
    }

    #[test]
    fn budgets_are_positive_seconds_under_the_three_names() {
        let only_known = ["quality.mutants_budget_seconds takes only build, first_run, later"];
        for accepted in [
            "",
            "mutants_budget_seconds = {}",
            "mutants_budget_seconds = { later = 1 }",
            "mutants_budget_seconds = { build = 900, first_run = 300, later = 60 }",
        ] {
            assert_eq!(failures(accepted), [""; 0], "{accepted}");
        }
        for refused in [
            "mutants_budget_seconds = 60",
            "mutants_budget_seconds = { first = 300, later = 0 }",
        ] {
            assert_eq!(failures(refused), only_known, "{refused}");
        }
        assert_eq!(
            failures("mutants_budget_seconds = { build = 0, first_run = 1.5, later = true }"),
            ["build", "first_run", "later"].map(|name| format!(
                "quality.mutants_budget_seconds.{name} must be a positive integer"
            ))
        );
    }

    #[test]
    fn fixtures_are_holder_commands_by_name() {
        for accepted in [
            "mutants_fixtures = {}",
            r#"mutants_fixtures = { keycloak = ["python3", "fixtures.py", ""], postgres = ["hold"] }"#,
        ] {
            assert_eq!(failures(accepted), [""; 0], "{accepted}");
        }
        assert_eq!(
            failures(r#"mutants_fixtures = ["python3", "fixtures.py"]"#),
            ["quality.mutants_fixtures must be a table of holder commands"]
        );
        assert_eq!(
            failures(
                r#"mutants_fixtures = { a = "python3 fixtures.py", b = [], c = [""], d = ["hold", 1], e = ["hold"] }"#
            ),
            ["a", "b", "c", "d"].map(|name| format!(
                "quality.mutants_fixtures.{name} must be an array of strings that starts with a program"
            ))
        );
    }
}
