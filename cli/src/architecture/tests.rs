use std::{collections::BTreeMap, path::PathBuf};

use super::{RenderedTree, mermaid, render};

#[test]
fn ids_keep_only_the_safe_alphabet() {
    assert_eq!(mermaid::id("r_", "Suite hub"), "r_suite_hub");
    assert_eq!(mermaid::id("r_", "Ünï \"co\" | <x>"), "r_n_co_x");
    assert_eq!(mermaid::id("p_", "my-app--2"), "p_my_app_2");
}

#[test]
fn labels_escape_mermaid_syntax() {
    assert_eq!(
        mermaid::label(&["a \"b\" <c> #1 | d", "e"]),
        "\"a #quot;b#quot; #lt;c#gt; #35;1 #124; d<br/>e\""
    );
}

fn tree(files: &[(&str, &str)]) -> BTreeMap<PathBuf, Vec<u8>> {
    files
        .iter()
        .map(|(path, text)| (PathBuf::from(path), text.as_bytes().to_vec()))
        .collect()
}

const WEB_ONLY: &str = "schema_version = 1\ntemplate_version = \"0.1.0\"\n[app]\nname = \"w\"\n\
[capabilities]\nbackend = false\nmobile = false\nweb = true\n\
[dependencies.baukit]\nsource = \"registry\"\nversion = \"0.1.0\"\n\
[openapi]\nschema = \"backend/openapi.json\"\n";

#[test]
fn a_product_without_a_backend_needs_no_deploy_or_openapi_inputs() -> anyhow::Result<()> {
    let files = tree(&[("baukit.toml", WEB_ONLY)]);
    let document = render(&RenderedTree::new(&files))?;
    assert!(!document.contains("deploy/values.yaml is missing"));
    assert!(!document.contains("## Interfaces"));
    assert!(document.contains("No backend, so no data leaves the clients"));
    Ok(())
}

#[test]
fn a_call_of_the_product_to_itself_is_no_external_service() -> anyhow::Result<()> {
    let app = "w";
    let probe = format!("{LEDGER}callers = [\"outside-chart\"]\n").replace("Ledger", app);
    assert!(
        WEB_ONLY.contains(&format!("name = \"{app}\"")),
        "{WEB_ONLY}"
    );
    let document = rendered("", &probe)?;
    assert!(!document.contains("Outside the app chart"), "{document}");
    assert!(!document.contains("External services"), "{document}");
    Ok(())
}

#[test]
fn a_party_only_the_app_reaches_is_in_the_context_view_without_a_gap() -> anyhow::Result<()> {
    let document = rendered("", &format!("{LEDGER}side = \"client\"\n"))?;
    assert!(
        document.contains("[\"Ledger<br/>subprocessor, EU\"]"),
        "{document}"
    );
    assert!(!document.contains("[egress.ledger]"), "{document}");
    assert!(!document.contains("External services"), "{document}");
    Ok(())
}

#[test]
fn a_missing_manifest_is_an_error_not_a_panic() {
    let files = tree(&[]);
    let error = render(&RenderedTree::new(&files)).err();
    assert!(error.is_some_and(|error| error.to_string().contains("baukit.toml is missing")));
}

#[test]
fn an_unknown_operator_field_is_an_error() {
    let manifest = format!(
        "{WEB_ONLY}[architecture.operator]\nname = \"a\"\nlocation = \"EU\"\nphone = \"1\"\n"
    );
    let files = tree(&[("baukit.toml", &manifest)]);
    assert!(render(&RenderedTree::new(&files)).is_err());
}

const LEDGER: &str = "[egress.ledger]\nrecipient = \"Ledger\"\nrole = \"subprocessor\"\n\
purpose = \"book orders\"\nlocation = \"EU\"\ndata = [\"purchase\"]\n";

fn backend(capabilities: &str) -> String {
    WEB_ONLY.replace(
        "backend = false\n",
        &format!("backend = true\n{capabilities}"),
    )
}

fn rendered(capabilities: &str, inventory: &str) -> anyhow::Result<String> {
    let manifest = backend(capabilities);
    let files = tree(&[
        ("baukit.toml", &manifest),
        ("data-inventory.toml", inventory),
    ]);
    render(&RenderedTree::new(&files))
}

fn called_from(document: &str, recipient: &str) -> Vec<String> {
    document
        .lines()
        .filter_map(|line| {
            line.strip_prefix("| ")?
                .split_once(&format!(" → {recipient} ("))
        })
        .map(|(caller, _)| caller.to_owned())
        .collect()
}

#[test]
fn each_caller_gets_its_own_edge() -> anyhow::Result<()> {
    let inventory = format!("{LEDGER}callers = [\"migration-job\", \"worker\", \"api\"]\n");
    let document = rendered("worker = true\n", &inventory)?;
    assert_eq!(
        called_from(&document, "Ledger"),
        ["API", "Worker", "Migration job"]
    );
    assert!(!document.contains("[egress.ledger]"));
    Ok(())
}

#[test]
fn an_entry_without_callers_is_a_gap_and_not_an_edge() -> anyhow::Result<()> {
    for inventory in [LEDGER.to_owned(), format!("{LEDGER}callers = []\n")] {
        let document = rendered("worker = true\n", &inventory)?;
        assert!(document.contains("- `[egress.ledger]` in data-inventory.toml has no `callers`, so this page does not show which process calls Ledger."));
        assert!(called_from(&document, "Ledger").is_empty());
        assert!(!document.contains("| c_ledger"));
        assert!(document.contains("c_ledger[\"Ledger\"]"));
    }
    Ok(())
}

#[test]
fn a_caller_the_product_does_not_run_is_a_gap_and_not_an_edge() -> anyhow::Result<()> {
    let inventory = format!("{LEDGER}callers = [\"api\", \"worker\"]\n");
    let document = rendered("", &inventory)?;
    assert!(document.contains(
        "- `[egress.ledger]` in data-inventory.toml names the caller `worker`, which this product does not run, so this page leaves out that call to Ledger."
    ));
    assert_eq!(called_from(&document, "Ledger"), ["API"]);
    Ok(())
}

#[test]
fn a_process_outside_the_chart_gets_a_zone_and_claims_no_egress_control() -> anyhow::Result<()> {
    let inventory = format!("{LEDGER}callers = [\"api\", \"outside-chart\"]\n");
    let document = rendered("", &inventory)?;
    assert_eq!(
        called_from(&document, "Ledger"),
        ["API", "Process outside the chart"]
    );
    assert!(document.contains("[\"Outside the app chart\"]"));
    assert!(document.lines().any(|line| {
        line.starts_with("| Process outside the chart → Ledger (not stated) |")
            && line.ends_with("| not stated | none |")
    }));
    assert!(!document.contains("[egress.ledger]"));

    let without = rendered("", &format!("{LEDGER}callers = [\"api\"]\n"))?;
    assert!(!without.contains("Outside the app chart"));
    Ok(())
}

#[test]
fn a_product_without_a_backend_shows_a_process_outside_the_chart() -> anyhow::Result<()> {
    let inventory = format!("{LEDGER}callers = [\"outside-chart\"]\n");
    let files = tree(&[
        ("baukit.toml", WEB_ONLY),
        ("data-inventory.toml", &inventory),
    ]);
    let document = render(&RenderedTree::new(&files))?;
    assert_eq!(
        called_from(&document, "Ledger"),
        ["Process outside the chart"]
    );
    Ok(())
}

#[test]
fn an_unknown_caller_is_an_error_that_lists_the_valid_ones() {
    let inventory = format!("{LEDGER}callers = [\"cron\"]\n");
    let error = rendered("", &inventory)
        .err()
        .map(|error| format!("{error:#}"))
        .unwrap_or_default();
    for part in [
        "data-inventory.toml",
        "`cron`",
        "`api`",
        "`worker`",
        "`migration-job`",
        "`outside-chart`",
    ] {
        assert!(error.contains(part), "missing {part} in: {error}");
    }
}

fn protocol_edges<'a>(document: &'a str, model: &str) -> Option<&'a str> {
    document
        .lines()
        .find_map(|line| line.strip_prefix(&format!("| {model} | baukit | ")))?
        .split(" | ")
        .next()
}

#[test]
fn job_leases_show_only_the_processes_that_run_jobs() -> anyhow::Result<()> {
    for (capabilities, edges) in [
        ("", None),
        ("worker = true\n", Some("Worker → PostgreSQL")),
        ("auth = \"clerk\"\n", Some("API → PostgreSQL")),
        (
            "worker = true\nauth = \"clerk\"\n",
            Some("API → PostgreSQL, Worker → PostgreSQL"),
        ),
    ] {
        let document = rendered(capabilities, "")?;
        assert_eq!(
            protocol_edges(&document, "JobLease"),
            edges,
            "{capabilities}"
        );
    }
    Ok(())
}

#[test]
fn the_membership_cache_needs_sign_in() -> anyhow::Result<()> {
    let document = rendered("platform = true\n", "")?;
    assert_eq!(protocol_edges(&document, "MembershipCache"), None);
    let document = rendered("platform = true\nauth = \"oidc\"\n", "")?;
    assert_eq!(
        protocol_edges(&document, "MembershipCache"),
        Some("API → Suite hub")
    );
    Ok(())
}

#[test]
fn suite_links_run_between_the_product_and_its_peer_apps() -> anyhow::Result<()> {
    let platform = "platform = true\nworker = true\n";
    let document = rendered(platform, "")?;
    assert_eq!(protocol_edges(&document, "SuiteLink"), None);
    let peer = LEDGER
        .replace("egress.ledger", "egress.suite-peer")
        .replace("\"Ledger\"", "\"Peer apps\"");
    let document = rendered(
        platform,
        &format!("{peer}callers = [\"api\", \"worker\"]\n"),
    )?;
    assert_eq!(
        protocol_edges(&document, "SuiteLink"),
        Some("API → Peer apps, Worker → Peer apps")
    );
    let document = rendered(platform, &peer)?;
    assert_eq!(
        protocol_edges(&document, "SuiteLink"),
        Some("TODO → Peer apps")
    );
    Ok(())
}
