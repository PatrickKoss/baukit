//! The chosen objects of both credential kinds, on the in-memory stores and on PostgreSQL.

use std::{collections::BTreeMap, error::Error, num::NonZeroU32, sync::Arc};

use baukit_auth::{
    ApiTokenError, ApiTokenService, ApiTokenStore, NewApiToken, PostgresApiTokenStore, Principal,
    access::{ChosenObjects, Permission},
    ask_first::AskFirstChange,
    chosen_objects::{CheckedObjects, ObjectCheckError, ResourcesChange},
    client_grant::{
        ClientGrantChange, ClientGrantError, ClientGrantService, ClientGrantStore, LimitChange,
        PostgresClientGrantStore,
    },
};
use baukit_test::{
    InMemoryApiTokenStore, InMemoryClientGrantStore, InMemorySelectableObjects,
    PostgresTestContainer,
};
use jiff::{SignedDuration, Timestamp};
use sqlx::PgPool;
use uuid::Uuid;

use crate::merged::migrations;

type TestError = Box<dyn Error + Send + Sync>;

const NOTES_READ: Permission = Permission::new("notes:read").within("notebook");
const NOTES_WRITE: Permission = Permission::new("notes:write").within("notebook");
const PROFILE_READ: Permission = Permission::new("profile:read");
const PERMISSIONS: &[Permission] = &[NOTES_READ, NOTES_WRITE, PROFILE_READ];
const NOTEBOOK: &str = "notebook";

struct Account {
    owner_id: Uuid,
    objects: InMemorySelectableObjects,
}

impl Account {
    fn new() -> Self {
        Self {
            owner_id: Uuid::now_v7(),
            objects: InMemorySelectableObjects::new(),
        }
    }

    fn notebook(&self) -> Uuid {
        self.objects.insert(self.owner_id, NOTEBOOK, "Notes")
    }

    async fn checked(&self, ids: &[Uuid]) -> Result<CheckedObjects, ObjectCheckError> {
        let wanted = BTreeMap::from([(NOTEBOOK.to_owned(), ids.to_vec())]);
        CheckedObjects::check(&self.objects, self.owner_id, wanted).await
    }

    async fn choose(&self, ids: &[Uuid]) -> Result<ResourcesChange, ObjectCheckError> {
        self.checked(ids).await.map(ResourcesChange::set)
    }
}

fn chosen(ids: &[Uuid]) -> ChosenObjects {
    ChosenObjects::new(BTreeMap::from([(NOTEBOOK.to_owned(), ids.to_vec())]))
        .expect("chosen objects")
}

fn change(permissions: &[Permission], resources: ResourcesChange) -> ClientGrantChange {
    let names = permissions.iter().map(|permission| permission.as_str());
    ClientGrantChange {
        label: None,
        permissions: names.map(str::to_owned).collect(),
        ask_first: AskFirstChange::keep(),
        write_limit_per_day: LimitChange::Set(NonZeroU32::MIN),
        spend_limit_per_day: LimitChange::Keep,
        resources,
        expires_at: Timestamp::now() + SignedDuration::from_hours(24),
    }
}

fn assistant() -> Principal {
    Principal::new("alice")
        .with_client("https://id.example", "assistant")
        .with_scopes(PERMISSIONS.iter().map(|permission| permission.as_str()))
}

fn refused_change<T>(answer: &Result<T, ClientGrantError>) -> bool {
    matches!(answer, Err(ClientGrantError::InvalidResources(_)))
}

async fn the_choice_of_a_client_follows_its_changes(
    store: impl ClientGrantStore,
) -> Result<(), TestError> {
    let grants =
        ClientGrantService::new(Arc::new(store), &[NOTES_READ])?.with_chosen_objects(PERMISSIONS);
    let account = Account::new();
    let (first, second) = (account.notebook(), account.notebook());
    let owner_id = account.owner_id;
    grants.caller(owner_id, &assistant()).await?;
    let connected = grants.list_for_owner(owner_id).await?.remove(0);
    assert!(connected.resources.is_empty());
    let id = connected.id;
    let read = [NOTES_READ, PROFILE_READ];

    let both = account.choose(&[first, second]).await?;
    let narrowed = grants.change(owner_id, id, change(&read, both)).await?;
    assert_eq!(narrowed.resources, chosen(&[first, second]));
    let kept = change(&[NOTES_WRITE], ResourcesChange::keep());
    let kept = grants.change(owner_id, id, kept).await?;
    assert_eq!(kept.resources, chosen(&[first, second]));

    let last_taken = change(&[PROFILE_READ], ResourcesChange::keep());
    assert!(refused_change(
        &grants.change(owner_id, id, last_taken).await
    ));
    let unused = account.choose(&[first]).await?;
    let unused = change(&[PROFILE_READ], unused);
    assert!(refused_change(&grants.change(owner_id, id, unused).await));
    let missing = account.choose(&[first, Uuid::now_v7()]).await?;
    let missing = change(&read, missing);
    assert!(refused_change(&grants.change(owner_id, id, missing).await));
    assert_eq!(grants.list_for_owner(owner_id).await?, [kept]);

    account.objects.remove(first);
    let with_deleted = account.choose(&[first]).await?;
    let with_deleted = change(&read, with_deleted);
    let with_deleted = grants.change(owner_id, id, with_deleted).await?;
    assert_eq!(with_deleted.resources, chosen(&[first]));

    let every = change(&[PROFILE_READ], ResourcesChange::every());
    let every = grants.change(owner_id, id, every).await?;
    assert!(every.resources.is_empty());
    let deleted_again = account.choose(&[first]).await?;
    let deleted_again = change(&read, deleted_again);
    assert!(refused_change(
        &grants.change(owner_id, id, deleted_again).await
    ));

    let narrowed = change(&read, account.choose(&[second]).await?);
    grants.change(owner_id, id, narrowed).await?;
    grants.revoke(owner_id, id).await?;
    let reconnected = grants.reconnect(owner_id, id).await?;
    assert!(reconnected.resources.is_empty());
    assert_eq!(reconnected.write_limit_per_day, Some(NonZeroU32::MIN));
    Ok(())
}

async fn the_choice_of_a_token_is_checked_and_listed(
    store: impl ApiTokenStore,
) -> Result<(), TestError> {
    let tokens = ApiTokenService::new(Arc::new(store)).with_chosen_objects(PERMISSIONS);
    let account = Account::new();
    let (first, second) = (account.notebook(), account.notebook());
    let owner_id = account.owner_id;
    let expires_at = Timestamp::now() + SignedDuration::from_hours(1);
    let request = |scopes: &[&str]| NewApiToken::new("Backup", scopes.iter().copied(), expires_at);

    let both = account.checked(&[second, first]).await?;
    let narrowed = request(&["notes:read", "profile:read"]).with_resources(both.clone());
    let issued = tokens.issue(owner_id, narrowed).await?;
    assert_eq!(issued.token.resources, chosen(&[first, second]));
    let verified = tokens.verify(&issued.secret).await?;
    assert_eq!(verified.resources, chosen(&[first, second]));

    let foreign = Account::new().notebook();
    let foreign = account.checked(&[first, foreign]).await?;
    for refused in [
        request(&["profile:read"]).with_resources(both),
        request(&["notes:read"]).with_resources(foreign),
    ] {
        let answer = tokens.issue(owner_id, refused).await;
        assert!(matches!(answer, Err(ApiTokenError::InvalidResources(_))));
    }
    let listed = tokens.list_for_owner(owner_id).await?;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].resources, chosen(&[first, second]));

    let wide = tokens.issue(owner_id, request(&["notes:read"])).await?;
    assert!(wide.token.resources.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_client_in_memory_keeps_its_choice() -> Result<(), TestError> {
    the_choice_of_a_client_follows_its_changes(InMemoryClientGrantStore::new()).await
}

#[tokio::test]
async fn a_token_in_memory_keeps_its_choice() -> Result<(), TestError> {
    the_choice_of_a_token_is_checked_and_listed(InMemoryApiTokenStore::new()).await
}

#[tokio::test]
async fn a_product_that_names_no_permissions_takes_no_choice() -> Result<(), TestError> {
    let account = Account::new();
    let notebook = account.notebook();
    let tokens = ApiTokenService::new(Arc::new(InMemoryApiTokenStore::new()));
    let expires_at = Timestamp::now() + SignedDuration::from_hours(1);
    let request = NewApiToken::new("Backup", ["notes:read"], expires_at)
        .with_resources(account.checked(&[notebook]).await?);
    let answer = tokens.issue(account.owner_id, request).await;
    assert!(matches!(answer, Err(ApiTokenError::InvalidResources(_))));

    let grants = ClientGrantService::new(Arc::new(InMemoryClientGrantStore::new()), &[NOTES_READ])?;
    grants.caller(account.owner_id, &assistant()).await?;
    let id = grants.list_for_owner(account.owner_id).await?[0].id;
    let narrowed = change(&[NOTES_READ], account.choose(&[notebook]).await?);
    assert!(refused_change(
        &grants.change(account.owner_id, id, narrowed).await
    ));
    Ok(())
}

async fn fixture() -> Result<(PostgresTestContainer, PgPool), TestError> {
    let migrations = migrations()?;
    let fixture = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = PgPool::connect(fixture.connection_url()).await?;
    Ok((fixture, pool))
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn both_kinds_in_postgres_keep_their_choice() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let grants = PostgresClientGrantStore::new(pool.clone());
    the_choice_of_a_client_follows_its_changes(grants).await?;
    the_choice_of_a_token_is_checked_and_listed(PostgresApiTokenStore::new(pool)).await
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_stored_choice_that_no_service_wrote_refuses_the_credential() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let owner_id = Uuid::now_v7();
    let grants = ClientGrantService::new(
        Arc::new(PostgresClientGrantStore::new(pool.clone())),
        &[NOTES_READ],
    )?;
    let tokens = ApiTokenService::new(Arc::new(PostgresApiTokenStore::new(pool.clone())));
    grants.caller(owner_id, &assistant()).await?;
    let expires_at = Timestamp::now() + SignedDuration::from_hours(1);
    let request = NewApiToken::new("Backup", ["notes:read"], expires_at);
    let issued = tokens.issue(owner_id, request).await?;
    let id = grants.list_for_owner(owner_id).await?[0].id;

    for stored in [
        r#"{"notebook": []}"#,
        r#"{"notebook": ["1"]}"#,
        r#"{"notebook": {"not": ["00000000-0000-0000-0000-000000000001"]}}"#,
        r#"{"": ["00000000-0000-0000-0000-000000000001"]}"#,
    ] {
        for statement in [
            "UPDATE client_grants SET resources = $1::jsonb",
            "UPDATE api_tokens SET resources = $1::jsonb",
        ] {
            sqlx::query(statement).bind(stored).execute(&pool).await?;
        }
        let caller = grants.caller(owner_id, &assistant()).await;
        assert!(
            matches!(caller, Err(ClientGrantError::Storage(_))),
            "{stored}"
        );
        let verified = tokens.verify(&issued.secret).await;
        assert!(
            matches!(verified, Err(ApiTokenError::Storage(_))),
            "{stored}"
        );
    }
    grants.revoke(owner_id, id).await?;
    tokens.revoke(owner_id, issued.token.id).await?;
    Ok(())
}
