use anyhow::{Context, Result};

use super::super::tests::product;
use super::super::*;
use crate::check::{CheckConfig, CheckOptions, Severity};

const PACKAGE: &str = "[package]\nname = \"app\"\nautotests = false\n\n[[test]]\nname = \"integration\"\npath = \"../../tests/main.rs\"\n";
const PROGRAM: &str = "backend/tests/main.rs";
const MAIN: &str = "mod conformance;\nmod support;";
const SUPPORT: &str =
    "pub enum TestPorts {}\nimpl ApiPorts for TestPorts { type Items = TestItems; }";
const SECOND: &str =
    "enum FailingPorts {}\nimpl shop_api::ApiPorts for FailingPorts { type Items = FailingItems; }";

fn findings(conformance: &str, settings: &str) -> Result<Vec<String>> {
    let root = product(
        PACKAGE,
        &[
            ("/backend/tests/main.rs", MAIN),
            ("/backend/tests/support/mod.rs", SUPPORT),
            ("/backend/tests/conformance.rs", conformance),
            ("src/lib.rs", "impl ApiPorts for ProductPorts {}"),
        ],
    )?;
    let config: CheckConfig = toml::from_str(settings)?;
    let found = TestPrograms.run(&CheckContext {
        root: root.path(),
        config: &config,
        options: CheckOptions::default(),
    })?;
    Ok(found
        .iter()
        .map(|finding| {
            assert_eq!(finding.severity, Severity::Error);
            finding.to_string()
        })
        .collect())
}

fn accepted(program: &str, reason: &str) -> String {
    format!("[test-programs.port-sets]\n\"{program}\" = \"{reason}\"\n")
}

#[test]
fn one_port_set_next_to_the_one_of_the_binary_passes() -> Result<()> {
    let user = "fn state<P: ApiPorts>(run: impl for<'a> Fn(&'a str)) -> ApiState<P> {}";
    assert_eq!(findings(user, "")?, Vec::<String>::new());
    Ok(())
}

#[test]
fn a_second_port_set_fails_with_both_files() -> Result<()> {
    let nested = format!("mod outage {{ {SECOND} }}");
    for second in [SECOND, &nested] {
        let found = findings(second, "")?;
        let [finding] = found.as_slice() else {
            anyhow::bail!("one finding: {found:?}");
        };
        assert!(
            finding.starts_with(&format!(
                "test-programs: {PROGRAM}: has 2 port sets: \
                 `FailingPorts` in backend/tests/conformance.rs, \
                 `TestPorts` in backend/tests/support/mod.rs. The compiler checks every route again"
            )),
            "{finding}"
        );
    }
    Ok(())
}

#[test]
fn a_program_of_its_own_may_have_its_own_port_set() -> Result<()> {
    let manifest =
        format!("{PACKAGE}\n[[test]]\nname = \"outage\"\npath = \"../../tests/outage.rs\"\n");
    let root = product(
        &manifest,
        &[
            ("/backend/tests/main.rs", SUPPORT),
            ("/backend/tests/outage.rs", SECOND),
        ],
    )?;
    let config = CheckConfig::default();
    let found = TestPrograms.run(&CheckContext {
        root: root.path(),
        config: &config,
        options: CheckOptions::default(),
    })?;
    assert!(found.is_empty(), "{found:?}");
    Ok(())
}

#[test]
fn a_waiver_needs_a_reason_and_a_second_port_set() -> Result<()> {
    let waived = accepted(PROGRAM, "The second set runs without the postgres feature.");
    assert_eq!(findings(SECOND, &waived)?, Vec::<String>::new());

    for (conformance, settings, problem) in [
        (SECOND, accepted(PROGRAM, " "), "has no reason"),
        ("", waived, "is no test program with more than one port set"),
    ] {
        let found = findings(conformance, &settings)?;
        let finding = found.first().context("a finding")?;
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            finding.starts_with(&format!(
                "test-programs: baukit-check.toml: [test-programs.port-sets] `{PROGRAM}` {problem}"
            )),
            "{finding}"
        );
    }
    Ok(())
}
