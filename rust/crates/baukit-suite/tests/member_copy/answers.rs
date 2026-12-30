//! Which answers the copy stores, and which it refuses.

use std::sync::Arc;

use baukit_suite::platform::{
    HubError, OrganizationRole,
    member_copy::{MemberCopyError, MemberCopySettings},
};

use super::world::{ACME, TestResult, UMBRELLA, World, settings};

const NOBODY: [&str; 0] = [];

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn the_first_event_of_an_organization_brings_everybody() -> TestResult {
    let world = World::new().await?;
    world.allow(ACME, &["alice", "bob"]).await;
    world.membership_event(ACME, "bob").await?;
    assert_eq!(world.hub.calls(), 0, "an event does not call the hub");
    world.run_jobs().await?;
    assert_eq!(world.members(ACME).await?, ["alice", "bob"]);
    assert_eq!(world.open_requests().await?, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_event_brings_a_new_role() -> TestResult {
    let world = World::new().await?;
    world.allow(ACME, &["alice"]).await;
    world.membership_event(ACME, "alice").await?;
    world.run_jobs().await?;

    world
        .hub
        .allow(ACME, "alice", OrganizationRole::Admin)
        .await;
    world.membership_event(ACME, "alice").await?;
    world.run_jobs().await?;
    let mut connection = world.pool.acquire().await?;
    let access = world.copy.access(&mut connection, ACME, "alice").await?;
    assert_eq!(access.role, Some(OrganizationRole::Admin));
    let organizations = world
        .copy
        .organizations_of(&mut connection, "alice")
        .await?;
    let organizations: Vec<_> = organizations
        .iter()
        .map(|item| (item.organization_id, item.account_role))
        .collect();
    assert_eq!(organizations, [(ACME, OrganizationRole::Admin)]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_organization_that_the_hub_hides_has_no_members() -> TestResult {
    let world = World::new().await?;
    world.allow(ACME, &["alice"]).await;
    world.organization_event(ACME).await?;
    world.run_jobs().await?;
    let hidden = HubError::Rejected {
        status: 404,
        code: Some("platform_organization_not_found".to_owned()),
    };
    world.hub.refuse(ACME, Some(hidden)).await;
    world.organization_event(ACME).await?;
    world.run_jobs().await?;
    assert_eq!(world.members(ACME).await?, NOBODY);

    world.hub.refuse(ACME, None).await;
    world.organization_event(ACME).await?;
    world.run_jobs().await?;
    assert_eq!(world.members(ACME).await?, ["alice"]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_product_can_store_only_people_with_an_account() -> TestResult {
    let world = World::with(MemberCopySettings {
        only_local_accounts: true,
        ..settings()
    })
    .await?;
    world.create_account("bob").await?;
    for organization in [ACME, UMBRELLA] {
        world.allow(organization, &["alice", "bob"]).await;
        world.seat_event(organization, "alice").await?;
    }
    let subjects: Vec<String> =
        sqlx::query_scalar("SELECT DISTINCT suite_subject FROM platform_member_requests")
            .fetch_all(&world.pool)
            .await?;
    assert_eq!(subjects, [""], "a request names nobody without an account");
    world.run_jobs().await?;
    world.copy.read_person("alice").await?;
    assert_eq!(world.members(ACME).await?, ["bob"]);

    world.create_account("alice").await?;
    world.copy.read_person("alice").await?;
    assert_eq!(world.members(ACME).await?, ["alice", "bob"]);
    assert_eq!(world.members(UMBRELLA).await?, ["alice", "bob"]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_read_after_a_sign_in_tries_again_when_an_older_listing_ends_first() -> TestResult {
    let world = Arc::new(
        World::with(MemberCopySettings {
            only_local_accounts: true,
            ..settings()
        })
        .await?,
    );
    world.create_account("bob").await?;
    world.allow(ACME, &["bob"]).await;
    world.ask_for_listing(ACME).await?;
    let mut only_bob = world.hub.hold_page(0).await;
    let listing = world.start_job();
    only_bob.reached().await;

    world.allow(ACME, &["alice"]).await;
    world.create_account("alice").await?;
    let mut both = world.hub.hold_page(0).await;
    let copy = Arc::clone(&world.copy);
    let sign_in = tokio::spawn(async move { copy.read_person("alice").await });
    both.reached().await;
    only_bob.release();
    listing.await??;
    assert_eq!(world.members(ACME).await?, ["bob"]);

    both.release();
    sign_in.await??;
    assert_eq!(world.members(ACME).await?, ["alice", "bob"]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_sign_in_brings_organizations_nobody_has_listed_yet() -> TestResult {
    let world = World::new().await?;
    world.allow(ACME, &["alice", "bob"]).await;
    world.copy.read_person("alice").await?;
    assert_eq!(world.members(ACME).await?, ["alice"]);
    world.run_jobs().await?;
    assert_eq!(world.members(ACME).await?, ["alice", "bob"]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_failed_read_after_a_sign_in_is_an_error() -> TestResult {
    let world = World::new().await?;
    world.hub.fail_with(Some(HubError::Unavailable)).await;
    let read = world.copy.read_person("alice").await;
    assert!(matches!(
        read,
        Err(MemberCopyError::Hub(HubError::Unavailable))
    ));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_organization_that_is_too_large_is_never_stored_in_part() -> TestResult {
    let world = World::with(MemberCopySettings {
        max_members: 2,
        ..settings()
    })
    .await?;
    world.allow(ACME, &["alice", "bob"]).await;
    world.organization_event(ACME).await?;
    world.run_jobs().await?;

    world.allow(ACME, &["carol", "dave"]).await;
    world.hub.remove(ACME, "alice").await;
    world.organization_event(ACME).await?;
    world.seat_event(ACME, "alice").await?;
    world.run_jobs().await?;
    assert_eq!(world.members(ACME).await?, ["bob"]);
    assert_eq!(world.open_requests().await?, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_answer_without_a_name_is_not_stored() -> TestResult {
    let world = World::new().await?;
    world.allow(ACME, &["", "alice"]).await;
    world.organization_event(ACME).await?;
    let result = world.run_job().await?.ok_or("no job was due")?;
    assert!(result.is_err());
    assert_eq!(world.members(ACME).await?, NOBODY);
    Ok(())
}
