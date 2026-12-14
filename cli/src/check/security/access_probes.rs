//! A product with user accounts runs the access probes of `baukit-test` over its API document, and
//! searches its database for an erased account.

use std::{fs, io, path::Path};

use anyhow::{Context, Result};
use serde_json::Value;

use super::NAME;
use crate::{
    check::{Finding, walk},
    compliance::inventory::INVENTORY_PATH,
    doctor_layout::{is_fixture_path, symbols},
    read_manifest,
    rust_paths::{Imports, calls},
};

const MANIFEST: &str = "baukit.toml";
const PROBE_CRATE: &str = "baukit_test";
const TEST_MODULE: &str = "#[cfg(test)]";
const HTTP_METHODS: [&str; 8] = [
    "get", "put", "post", "delete", "patch", "head", "options", "trace",
];

struct Probe {
    assertion: &'static str,
    check: &'static str,
    finding: &'static str,
}

const CROSS_TENANT: Probe = Probe {
    assertion: "assert_cross_tenant_denied",
    check: "check_cross_tenant_denied",
    finding: "has signed-in routes with an id in the path, and no test calls `baukit_test::assert_cross_tenant_denied`, which proves that a second user is denied on each",
};
const AUTH_NEGATIVE: Probe = Probe {
    assertion: "assert_auth_negative_suite",
    check: "check_auth_negative_suite",
    finding: "has signed-in routes, and no test calls `baukit_test::assert_auth_negative_suite`, which proves that each refuses expired, foreign and forged tokens",
};
const SUBJECT_ERASURE: Probe = Probe {
    assertion: "assert_subject_erased",
    check: "check_subject_erased",
    finding: "the product has accounts, and no test calls `baukit_test::assert_subject_erased`, which proves that no table keeps the subject or the user id after an erasure",
};

/// What the API document says about its signed-in routes.
#[derive(Debug, Default, PartialEq, Eq)]
struct SecuredRoutes {
    any: bool,
    by_id: bool,
}

pub(super) fn findings(root: &Path) -> Result<Vec<Finding>> {
    if !root.join(MANIFEST).is_file() {
        return Ok(Vec::new());
    }
    let manifest = read_manifest(root)?;
    // Without an identity provider there is one shared credential: no second user to deny and no
    // issuer whose tokens the negative suite could forge.
    if manifest.capabilities.auth.is_none() || !manifest.capabilities.components.backend() {
        return Ok(Vec::new());
    }
    let schema = &manifest.openapi.schema;
    let mut missing: Vec<Probe> = Vec::new();
    if root.join(INVENTORY_PATH).is_file() {
        missing.push(SUBJECT_ERASURE);
    }
    let mut findings = Vec::new();
    if let Some(routes) = read_secured_routes(root, schema)? {
        let needed = [(routes.by_id, CROSS_TENANT), (routes.any, AUTH_NEGATIVE)];
        missing.extend(
            needed
                .into_iter()
                .filter_map(|(needed, probe)| needed.then_some(probe)),
        );
    } else {
        findings.push(Finding::error(
            NAME,
            schema,
            "missing; without the API document nothing says which routes need the access probes",
        ));
    }
    remove_called(root, &mut missing)?;
    findings.extend(missing.iter().map(|probe| {
        let path = if probe.assertion == SUBJECT_ERASURE.assertion {
            INVENTORY_PATH
        } else {
            schema
        };
        Finding::error(NAME, path, probe.finding)
    }));
    Ok(findings)
}

/// `None` when the product has no API document.
fn read_secured_routes(root: &Path, schema: &str) -> Result<Option<SecuredRoutes>> {
    let text = match fs::read_to_string(root.join(schema)) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("failed to read {schema}")),
    };
    let document =
        serde_json::from_str(&text).with_context(|| format!("invalid JSON in {schema}"))?;
    Ok(Some(secured_routes(&document)))
}

fn secured_routes(document: &Value) -> SecuredRoutes {
    let mut routes = SecuredRoutes::default();
    let paths = document.get("paths").and_then(Value::as_object);
    for (path, item) in paths.into_iter().flatten() {
        let secured = HTTP_METHODS
            .iter()
            .filter_map(|method| item.get(method))
            .any(|operation| requires_credential(document, operation));
        routes.any |= secured;
        routes.by_id |= secured && path.contains('{');
    }
    routes
}

/// An empty requirement in the list makes the credential optional.
fn requires_credential(document: &Value, operation: &Value) -> bool {
    operation
        .get("security")
        .or_else(|| document.get("security"))
        .and_then(Value::as_array)
        .is_some_and(|requirements| {
            !requirements.is_empty()
                && requirements.iter().all(|requirement| {
                    requirement
                        .as_object()
                        .is_some_and(|schemes| !schemes.is_empty())
                })
        })
}

fn remove_called(root: &Path, missing: &mut Vec<Probe>) -> Result<()> {
    let sources = walk::files(root, |path| {
        path.extension().is_some_and(|extension| extension == "rs")
            && !is_fixture_path(path.strip_prefix(root).unwrap_or(path))
    })?;
    for path in sources {
        if missing.is_empty() {
            return Ok(());
        }
        let Some(text) = walk::read_text(&path)? else {
            continue;
        };
        if !missing.iter().any(|probe| mentions(&text, probe)) {
            continue;
        }
        let called = baukit_test_calls(&text)?;
        missing.retain(|probe| {
            !called
                .iter()
                .any(|name| name == probe.assertion || name == probe.check)
        });
    }
    Ok(())
}

fn mentions(text: &str, probe: &Probe) -> bool {
    text.contains(probe.assertion) || text.contains(probe.check)
}

/// The functions of `baukit_test` that the code calls, whatever name a `use` gives them. Comments,
/// strings, definitions and bare imports are no calls.
fn baukit_test_calls(text: &str) -> Result<Vec<String>> {
    let code = symbols(text, true).replace(TEST_MODULE, "");
    let imports = Imports::parse(&code);
    Ok(calls(&code, &imports)?
        .into_iter()
        .filter(|call| !call.method)
        .filter_map(|call| {
            let from_crate = call.path.first().is_some_and(|first| first == PROBE_CRATE);
            let from_glob = call.path.len() == 1
                && imports
                    .globs
                    .iter()
                    .any(|glob| glob.first().is_some_and(|first| first == PROBE_CRATE));
            (from_crate || from_glob).then(|| call.path.last().cloned())?
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn calls_resolve_through_paths_imports_and_renames() -> Result<()> {
        for source in [
            "async fn t() { baukit_test::assert_cross_tenant_denied(&d).await; }",
            "use baukit_test::assert_cross_tenant_denied;\nfn t() { assert_cross_tenant_denied(&d); }",
            "use baukit_test::{Case, assert_cross_tenant_denied as denied};\nfn t() { denied(&d); }",
            "use baukit_test::*;\nfn t() { assert_cross_tenant_denied(&d); }",
            "#[cfg(test)]\nmod tests {\n use baukit_test::assert_cross_tenant_denied;\n fn t() { assert_cross_tenant_denied(&d); }\n}",
        ] {
            assert!(
                baukit_test_calls(source)?.contains(&CROSS_TENANT.assertion.to_owned()),
                "{source}"
            );
        }
        Ok(())
    }

    #[test]
    fn comments_strings_imports_and_other_functions_are_no_calls() -> Result<()> {
        for source in [
            "// baukit_test::assert_cross_tenant_denied(&d)",
            "/* baukit_test::assert_cross_tenant_denied(&d) */",
            "const A: &str = \"baukit_test::assert_cross_tenant_denied(&d)\";",
            "use baukit_test::assert_cross_tenant_denied;",
            "fn assert_cross_tenant_denied(d: &Value) {}",
            "use crate::support::assert_cross_tenant_denied;\nfn t() { assert_cross_tenant_denied(&d); }",
        ] {
            assert_eq!(baukit_test_calls(source)?, [""; 0], "{source}");
        }
        Ok(())
    }

    #[test]
    fn a_route_counts_when_every_alternative_needs_a_credential() {
        let document = |path: &str, security: Value| json!({"paths": {path: {"parameters": [], "get": {"security": security}}}});
        let secured = |any, by_id| SecuredRoutes { any, by_id };
        let bearer = json!([{"bearer": []}]);
        assert_eq!(
            secured_routes(&document("/items/{id}", bearer.clone())),
            secured(true, true)
        );
        assert_eq!(
            secured_routes(&document("/items", bearer.clone())),
            secured(true, false)
        );
        for open in [json!([]), json!([{}]), json!([{"bearer": []}, {}])] {
            assert_eq!(
                secured_routes(&document("/items/{id}", open)),
                secured(false, false)
            );
        }
        let inherited = json!({"security": bearer, "paths": {"/items": {"get": {}}}});
        assert_eq!(secured_routes(&inherited), secured(true, false));
    }
}
