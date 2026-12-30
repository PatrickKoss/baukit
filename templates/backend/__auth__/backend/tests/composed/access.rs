use std::{error::Error, net::SocketAddr};

use axum::{Extension, extract::ConnectInfo};
use serde_json::Value;

use {{ context.app_crate }}_api::{access::access_table, openapi_document};
use {{ context.app_crate }}_bin::{activity_action_list, permission_list};

use super::support::{self, Quota};

#[tokio::test]
async fn every_route_follows_its_access_rule() -> Result<(), Box<dyn Error>> {
    let composed = support::compose(&Quota::GENEROUS, None).await?;
    let table = access_table()?;
    for (method, path) in &composed.api.late_routes {
        assert!(
            table
                .rules()
                .any(|(ruled, rule_path, _)| ruled == method && rule_path == *path),
            "{method} {path} has no rule in access.rs, so it answers 403 to everyone"
        );
    }
    let client: SocketAddr = "10.11.0.1:40000".parse()?;
    let router = composed.api.router.layer(Extension(ConnectInfo(client)));
    let report = baukit_test::assert_access_table(&router, &table, &openapi_document()).await;
    assert!(!report.guarded.is_empty(), "{report}");
    Ok(())
}

#[test]
fn committed_permissions_have_no_drift() -> Result<(), Box<dyn Error>> {
    let committed: Value = serde_json::from_str(include_str!("../../permissions.json"))?;
    assert_eq!(
        permission_list()?,
        committed,
        "run ./scripts/openapi.sh and review the changed permissions and defaults"
    );
    Ok(())
}

#[test]
fn committed_activity_actions_have_no_drift() -> Result<(), Box<dyn Error>> {
    let committed: Value = serde_json::from_str(include_str!("../../activity-actions.json"))?;
    assert_eq!(
        activity_action_list(),
        committed,
        "run ./scripts/openapi.sh, review the changed actions and add their labels to the apps"
    );
    Ok(())
}
