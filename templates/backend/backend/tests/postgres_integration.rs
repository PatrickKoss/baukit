use baukit_core::{clock::Clock, rng::OsSecretRng};
use std::{
    error::Error,
    num::{NonZeroU32, NonZeroUsize},
    sync::Arc,
};

{% if context.auth_enabled %}use baukit_auth::access::Selection;
{% endif %}use baukit_sync::purge::purge_tombstones;
use baukit_test::{SkewedClock, check_clock_skew};

{% if context.auth_enabled %}use crate::support::{database, owner_scoping, sessions};
{% else %}use crate::support::{database, owner_scoping};
{% endif %}
use {{ context.app_crate }}_domain::Item;
use {{ context.app_crate }}_domain::ItemPull;
use {{ context.app_crate }}_domain::SyncCursor;
use {{ context.app_crate }}_ports::ItemRepository;
use {{ context.app_crate }}_ports::RepositoryError;

{% if context.auth_enabled %}use {{ context.app_crate }}_postgres::PostgresUserRepository;
{% endif %}use {{ context.app_crate }}_postgres::{PostgresItemRepository, SYNCED_TABLES};

{% if context.auth_enabled %}use {{ context.app_crate }}_services::ItemService;
use {{ context.app_crate }}_services::UserService;
{% else %}use {{ context.app_crate }}_services::ItemService;
{% endif %}
const OWNER: &str = "postgres-owner";
const SYNC_OWNER: &str = "sync-owner";
const PAGE_OF_ONE: NonZeroUsize = NonZeroUsize::MIN;
const PURGE_LIMIT: NonZeroU32 = NonZeroU32::MIN.saturating_add(99);

fn pull(after: SyncCursor, horizon_revision: Option<i64>) -> ItemPull {
    ItemPull {
        after,
        horizon_revision,
        limit: PAGE_OF_ONE,
        device: None,
    }
}

/// A pull below the purge horizon answers `resync_required`; a resync pass that carries
/// `horizonRevision` pages through every row below it, one row per page.
#[tokio::test]
#[ignore = "requires a reachable Docker daemon; run explicitly for PostgreSQL adapter verification"]
async fn postgres_pull_pages_tombstones_and_guards_the_purge_horizon() -> Result<(), Box<dyn Error>>
{
{% if context.auth_enabled %}    sessions::system_writes(check_clock_skew(
        pull_pages_tombstones_and_guards_the_purge_horizon,
    ))
    .await?;
{% else %}    check_clock_skew(pull_pages_tombstones_and_guards_the_purge_horizon).await?;
{% endif %}    Ok(())
}

async fn pull_pages_tombstones_and_guards_the_purge_horizon(
    clock: SkewedClock,
) -> Result<(), Box<dyn Error>> {
    let (fixture, pool) = database::start().await?;
    let repository = PostgresItemRepository::new(pool.clone());
    let service = ItemService::new(Arc::new(repository.clone()), clock, OsSecretRng);
{% if context.auth_enabled %}    let kept = service
        .create(&sessions::caller(), SYNC_OWNER, "kept".to_owned())
        .await?;
    let second = service
        .create(&sessions::caller(), SYNC_OWNER, "second".to_owned())
        .await?;
    let purged = service
        .create(&sessions::caller(), SYNC_OWNER, "purged".to_owned())
        .await?;
    service
        .delete(&sessions::caller(), SYNC_OWNER, purged.id)
        .await?;
{% else %}    let kept = service.create(SYNC_OWNER, "kept".to_owned()).await?;
    let second = service.create(SYNC_OWNER, "second".to_owned()).await?;
    let purged = service.create(SYNC_OWNER, "purged".to_owned()).await?;
    service.delete(SYNC_OWNER, purged.id).await?;
{% endif %}
    let first_page = repository
        .pull(SYNC_OWNER, pull(SyncCursor::after_revision(0), None))
        .await?;
    assert_eq!(first_page.changes.len(), 1);
    assert_eq!(
        first_page.changes.first().map(|change| change.id),
        Some(kept.id)
    );
    assert!(first_page.more);
    assert_eq!(first_page.horizon_revision, None);

    let cutoff = clock.now() + jiff::SignedDuration::from_hours(1);
    purge_tombstones(&pool, SYNCED_TABLES, cutoff, PURGE_LIMIT).await?;
    let stale = repository
        .pull(SYNC_OWNER, pull(first_page.next, None))
        .await;
    assert!(
        matches!(
            stale,
            Err(RepositoryError::ResyncRequired {
                horizon_revision: 4
            })
        ),
        "{stale:?}"
    );

    let mut cursor = SyncCursor::after_revision(0);
    let mut horizon = None;
    let mut seen = Vec::new();
    loop {
        let page = repository.pull(SYNC_OWNER, pull(cursor, horizon)).await?;
        seen.extend(page.changes.iter().map(|change| change.id));
        cursor = page.next;
        horizon = page.horizon_revision;
        if !page.more {
            break;
        }
    }
    assert_eq!(seen, vec![kept.id, second.id]);
    assert_eq!(cursor, SyncCursor::after_revision(4));
    assert_eq!(horizon, None);
    pool.close().await;
    drop(fixture);
    Ok(())
}

#[tokio::test]
#[ignore = "requires a reachable Docker daemon; run explicitly for PostgreSQL adapter verification"]
async fn postgres_adapter_crud() -> Result<(), Box<dyn Error>> {
{% if context.auth_enabled %}    sessions::system_writes(check_clock_skew(adapter_crud)).await?;
{% else %}    check_clock_skew(adapter_crud).await?;
{% endif %}    Ok(())
}

async fn adapter_crud(clock: SkewedClock) -> Result<(), Box<dyn Error>> {
    let (fixture, pool) = database::start().await?;
    let repository = Arc::new(PostgresItemRepository::new(pool.clone()));
    let service = ItemService::new(
        Arc::<PostgresItemRepository>::clone(&repository),
        clock,
        OsSecretRng,
    );
{% if context.auth_enabled %}    let users = UserService::new(Arc::new(PostgresUserRepository::new(
        pool.clone(),
        baukit_erasure::PostgresErasureStore::new(
            pool.clone(),
            baukit_erasure::test_support::started_hash_keys(&pool).await?,
        ),
    )));
{% endif %}
{% if context.auth_enabled %}    let created = service
        .create(&sessions::caller(), OWNER, "postgres item".to_owned())
        .await?;
{% else %}    let created = service.create(OWNER, "postgres item".to_owned()).await?;
{% endif %}{% if context.auth_enabled %}    assert_eq!(
        service.get(OWNER, created.id, Selection::EVERY).await?,
        created
    );
    assert_eq!(
        service.list(OWNER, Selection::EVERY).await?,
        vec![created.clone()]
    );
{% else %}    assert_eq!(service.get(OWNER, created.id).await?, created);
    assert_eq!(service.list(OWNER).await?, vec![created.clone()]);
{% endif %}    let updated = service
        .update({% if context.auth_enabled %}&sessions::caller(), {% endif %}OWNER, created.id, "updated".to_owned())
        .await?;
    assert_eq!(updated.name, "updated");
{% if context.auth_enabled %}    service
        .delete(&sessions::caller(), OWNER, created.id)
        .await?;
{% else %}    service.delete(OWNER, created.id).await?;
{% endif %}    assert!(service.list(OWNER{% if context.auth_enabled %}, Selection::EVERY{% endif %}).await?.is_empty());
    owner_scoping::assert_items_are_owner_scoped(repository.as_ref()).await?;
    owner_scoping::assert_a_foreign_id_acts_like_an_unused_one(repository.as_ref()).await?;
{% if context.auth_enabled %}
    let first = users.resolve_subject("oidc-subject", None).await?;
    let second = users.resolve_subject("oidc-subject", None).await?;
    assert_eq!(first, second);
{% endif %}
    pool.close().await;
    drop(fixture);
    Ok(())
}

/// The server's clock can go back below the time a row already has. Clients that compare `updated_at`
/// in milliseconds still have to see the next write as the newer one.
#[tokio::test]
#[ignore = "requires a reachable Docker daemon; run explicitly for PostgreSQL adapter verification"]
async fn a_write_raises_a_future_updated_at() -> Result<(), Box<dyn Error>> {
    let (fixture, pool) = database::start().await?;
    let repository = PostgresItemRepository::new(pool.clone());
    let item = Item {
        id: uuid::Uuid::from_u128(1),
        owner_id: OWNER.to_owned(),
        name: "first".to_owned(),
    };
{% if context.auth_enabled %}    sessions::system_writes(repository.create(&sessions::caller(), item.clone())).await?;
{% else %}    repository.create(item.clone()).await?;
{% endif %}    sqlx::query("UPDATE items SET updated_at = now() + interval '1 day' WHERE id = $1")
        .bind(item.id)
        .execute(&pool)
        .await?;
    let future = updated_at_millis(&pool, item.id).await?;

{% if context.auth_enabled %}    let edited = sessions::system_writes(repository.update(
        &sessions::caller(),
        Item {
            name: "second".to_owned(),
            ..item.clone()
        },
    ))
    .await?;
{% else %}    let edited = repository
        .update(Item {
            name: "second".to_owned(),
            ..item.clone()
        })
        .await?;
{% endif %}    assert!(edited.is_some());
    let after_update = updated_at_millis(&pool, item.id).await?;
    assert!(after_update > future, "{after_update} <= {future}");

{% if context.auth_enabled %}    assert!(sessions::system_writes(repository.delete(&sessions::caller(), OWNER, item.id)).await?);
{% else %}    assert!(repository.delete(OWNER, item.id).await?);
{% endif %}    let after_delete = updated_at_millis(&pool, item.id).await?;
    assert!(
        after_delete > after_update,
        "{after_delete} <= {after_update}"
    );

    pool.close().await;
    drop(fixture);
    Ok(())
}

async fn updated_at_millis(pool: &sqlx::PgPool, id: uuid::Uuid) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT floor(extract(epoch FROM updated_at) * 1000)::bigint FROM items WHERE id = $1",
    )
    .bind(id)
    .fetch_one(pool)
    .await
}

/// Only a second item with the same id is a conflict. The `CHECK` on a blank name also fails in the
/// database, and no caller can settle that by choosing another id.
#[tokio::test]
#[ignore = "requires a reachable Docker daemon; run explicitly for PostgreSQL adapter verification"]
async fn only_a_duplicate_item_id_is_a_conflict() -> Result<(), Box<dyn Error>> {
    let (fixture, pool) = database::start().await?;
    let repository = PostgresItemRepository::new(pool.clone());
    let item = Item {
        id: uuid::Uuid::from_u128(1),
        owner_id: OWNER.to_owned(),
        name: "first".to_owned(),
    };
    let blank = Item {
        id: uuid::Uuid::from_u128(2),
        name: " ".to_owned(),
        ..item.clone()
    };
{% if context.auth_enabled %}    sessions::system_writes(repository.create(&sessions::caller(), item.clone())).await?;
{% else %}    repository.create(item.clone()).await?;
{% endif %}
{% if context.auth_enabled %}    let duplicate = sessions::system_writes(repository.create(&sessions::caller(), item)).await;
{% else %}    let duplicate = repository.create(item).await;
{% endif %}    assert!(
        matches!(duplicate, Err(RepositoryError::Conflict)),
        "{duplicate:?}"
    );
{% if context.auth_enabled %}    let refused = sessions::system_writes(repository.create(&sessions::caller(), blank)).await;
{% else %}    let refused = repository.create(blank).await;
{% endif %}    assert!(
        matches!(refused, Err(RepositoryError::Unavailable(_))),
        "{refused:?}"
    );

    pool.close().await;
    drop(fixture);
    Ok(())
}
