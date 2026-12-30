use std::{fs, path::Path};

use anyhow::Context;
use baukit_cli::{
    AuthProvider, Component, Components, NewOptions, QualityProfile, doctor, generate_new,
    security_txt::CivilDate,
};

const MERGE: &str = "late.push(mcp);";
const MOUNT: &str = "let mcp = baukit_mcp::router(";
const WRAPPER: &str = r#"
use std::sync::Arc;

pub async fn router(
    config: baukit_mcp::McpConfig,
    verifier: impl baukit_auth::IdentityVerifier,
    services: baukit_mcp::McpServices,
    store: impl baukit_ratelimit::RateLimitStore,
    policy: Arc<dyn baukit_mcp::AuthenticationPolicy>,
) -> Result<axum::Router, baukit_mcp::McpConfigError> {
    Ok(baukit_mcp::router(config, verifier, services, store, policy).await?)
}
"#;
const MERGE_INTO: &str = r"
fn merge_into(api: Router, mcp: Router, limits: Option<&RateLimits>) -> Router {
    api.merge(crate::rate_limits::rate_limited(mcp, limits))
}
";

struct Product {
    _parent: tempfile::TempDir,
    src: std::path::PathBuf,
    compose: String,
}

fn product() -> anyhow::Result<Product> {
    let parent = tempfile::tempdir()?;
    let options = NewOptions {
        name: "mount-mcp".to_owned(),
        directory: parent.path().to_path_buf(),
        components: Components::from([Component::Backend, Component::Mcp]),
        auth: Some(AuthProvider::Oidc),
        force: false,
        into_existing: false,
        resolve_lockfiles: false,
        baukit_path: None,
        port_offset: 0,
        quality: QualityProfile::Standard,
        issued_on: CivilDate::new(2026, 1, 15).ok(),
    };
    let root = generate_new(&options)?;
    let src = root.join("backend/crates/mount-mcp-bin/src");
    let compose = fs::read_to_string(src.join("compose.rs"))?;
    assert!(compose.contains(MOUNT) && compose.contains(MERGE));
    fs::create_dir(src.join("compose"))?;
    fs::write(src.join("compose/mcp.rs"), WRAPPER)?;
    let library = fs::read_to_string(src.join("lib.rs"))?;
    fs::write(src.join("lib.rs"), format!("{library}\nmod wiring;\n"))?;
    fs::write(src.join("wiring.rs"), WRAPPER)?;
    Ok(Product {
        _parent: parent,
        src,
        compose,
    })
}

fn root(src: &Path) -> &Path {
    src.ancestors().nth(4).unwrap_or(src)
}

fn compose_with(product: &Product, imports: &str, call: &str, merge: &str) -> anyhow::Result<()> {
    let compose = product
        .compose
        .replace(MOUNT, &format!("let mcp_app = {call}("))
        .replace(MERGE, merge);
    fs::write(
        product.src.join("compose.rs"),
        format!("{imports}\n{compose}\nmod mcp;\n{MERGE_INTO}"),
    )?;
    Ok(())
}

#[test]
fn doctor_accepts_mcp_routers_called_through_module_paths() -> anyhow::Result<()> {
    let product = product()?;
    let limited = "let api = api.merge(rate_limited(mcp_app, limits.as_ref()));";
    for (call, merge) in [
        ("mcp::router", limited),
        ("self::mcp::router", limited),
        ("crate::compose::mcp::router", limited),
        ("super::wiring::router", limited),
        (
            "mcp::router",
            "let api = api.merge(crate::rate_limits::rate_limited(mcp_app, limits.as_ref()));",
        ),
        (
            "crate::compose::mcp::router",
            "let api = merge_into(api, mcp_app, limits.as_ref());",
        ),
    ] {
        compose_with(&product, "", call, merge)?;
        if let Err(error) = doctor(root(&product.src)) {
            panic!("{call} with {merge}: {error}");
        }
    }
    Ok(())
}

#[test]
fn doctor_rejects_module_path_mcp_routers_that_are_unmounted_or_unlimited() -> anyhow::Result<()> {
    let product = product()?;
    for (call, merge) in [
        ("crate::compose::mcp::router", "let api = api;"),
        ("mcp::router", "let api = api.merge(cors_only(mcp_app));"),
        (
            "super::wiring::router",
            "let api = api.merge(crate::rate_limits::not_rate_limited(mcp_app, limits.as_ref()));",
        ),
        (
            "crate::wiring::other::router",
            "let api = api.merge(rate_limited(mcp_app, limits.as_ref()));",
        ),
    ] {
        compose_with(&product, "", call, merge)?;
        let error = doctor(root(&product.src))
            .err()
            .map(|error| error.to_string())
            .unwrap_or_default();
        assert!(
            error.contains("router merge"),
            "{call} with {merge}: {error}"
        );
    }
    Ok(())
}

/// Moves the composition into the API binary, with the MCP router in a module below `src/bin/`.
fn compose_in_binary(product: &Product, declaration: &str, merge: &str) -> anyhow::Result<()> {
    let compose = product
        .compose
        .replace("use crate::", "use mount_mcp_bin::")
        .replace("crate::", "mount_mcp_bin::")
        .replace(MOUNT, "let mcp_app = wiring::router(")
        .replace(MERGE, merge);
    fs::write(
        product.src.join("bin/api.rs"),
        format!("{compose}\n{declaration}\nmod wiring;\n"),
    )?;
    fs::write(product.src.join("compose.rs"), "")?;
    fs::remove_file(product.src.join("wiring.rs"))?;
    Ok(())
}

#[test]
fn doctor_follows_an_mcp_router_in_a_module_of_a_binary() -> anyhow::Result<()> {
    let limited = "let api = api.merge(rate_limited(guard(mcp_app), limits.as_ref()));";
    for (declaration, file) in [
        ("", "bin/wiring.rs"),
        ("#[path = \"api/wiring.rs\"]", "bin/api/wiring.rs"),
    ] {
        let product = product()?;
        let place = product.src.join(file);
        fs::create_dir_all(place.with_file_name(""))?;
        fs::write(place, WRAPPER)?;
        compose_in_binary(&product, declaration, limited)?;
        doctor(root(&product.src)).with_context(|| format!("{file} was not followed"))?;
    }
    for (declaration, merge) in [
        ("", limited),
        (
            "#[path = \"api/wiring.rs\"]",
            "let api = api.merge(guard(mcp_app));",
        ),
        ("#[path = \"api/wiring.rs\"]", "let api = api;"),
    ] {
        let product = product()?;
        fs::create_dir_all(product.src.join("bin/api"))?;
        fs::write(product.src.join("bin/api/wiring.rs"), WRAPPER)?;
        compose_in_binary(&product, declaration, merge)?;
        let error = doctor(root(&product.src))
            .err()
            .map(|error| error.to_string())
            .unwrap_or_default();
        assert!(
            error.contains("router merge"),
            "{declaration} {merge}: {error}"
        );
    }
    Ok(())
}

#[test]
fn doctor_follows_use_items_to_the_mcp_router_and_the_rate_limiter() -> anyhow::Result<()> {
    let product = product()?;
    let limited = "let api = api.merge(rate_limited(mcp_app, limits.as_ref()));";
    for (imports, call, merge) in [
        (
            "use crate::compose::mcp as mounted;",
            "mounted::router",
            limited,
        ),
        (
            "use self::mcp::router as mcp_router;",
            "mcp_router",
            limited,
        ),
        ("use super::wiring;", "wiring::router", limited),
        (
            "use crate::{wiring::{self as relocated}, compose::mcp::router as unused};",
            "relocated::router",
            limited,
        ),
        (
            "use crate::rate_limits::rate_limited as limit;",
            "mcp::router",
            "let api = api.merge(limit(mcp_app, limits.as_ref()));",
        ),
    ] {
        compose_with(&product, imports, call, merge)?;
        if let Err(error) = doctor(root(&product.src)) {
            panic!("{imports} {call} with {merge}: {error}");
        }
    }
    compose_with(&product, "use crate::wiring::*;", "router", limited)?;
    let error = doctor(root(&product.src))
        .err()
        .map(|error| error.to_string())
        .unwrap_or_default();
    assert!(
        error.contains("router merge") && error.contains("use crate::wiring::*"),
        "{error}"
    );
    compose_with(
        &product,
        "use crate::cors::allow as rate_limited;",
        "mcp::router",
        limited,
    )?;
    let error = doctor(root(&product.src))
        .err()
        .map(|error| error.to_string())
        .unwrap_or_default();
    assert!(error.contains("router merge"), "{error}");
    Ok(())
}

#[test]
fn doctor_follows_an_mcp_router_passed_to_a_helper_that_merges_a_list() -> anyhow::Result<()> {
    let product = product()?;
    let (before, mounted) = product
        .compose
        .split_once(MOUNT)
        .context("no MCP router in compose.rs")?;
    let (arguments, after) = mounted
        .split_once(';')
        .context("the MCP router call has no end")?;
    let after = after.replace(MERGE, "let api = api.merge(late);");
    let helper = |routers: &str| {
        format!(
            "fn limited_routes(platform: Router, mcp: Router, limits: Option<&RateLimits>) -> Router {{\n    [{routers}].into_iter().fold(Router::new(), |routes, router| {{\n        routes.merge(rate_limited(router, limits))\n    }})\n}}"
        )
    };
    let compose = |routers: &str| {
        fs::write(
            product.src.join("compose.rs"),
            format!(
                "{before}let late = limited_routes(Router::new(), mcp::router({arguments}, limits.as_ref());{after}\nmod mcp;\n{}",
                helper(routers)
            ),
        )
    };
    compose("platform, mcp")?;
    doctor(root(&product.src)).context("doctor did not follow the helper")?;
    compose("platform")?;
    let error = doctor(root(&product.src))
        .err()
        .map(|error| error.to_string())
        .unwrap_or_default();
    assert!(error.contains("router merge"), "{error}");
    Ok(())
}
