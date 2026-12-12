#[path = "support/owner_scoping.rs"]
mod owner_scoping;

use baukit_core::{clock::SystemClock, rng::OsSecretRng};
use std::{
    error::Error,
    num::{NonZeroU32, NonZeroUsize},
    path::PathBuf,
    sync::Arc,
};

use baukit_sync::purge::{TombstoneTable, purge_tombstones};

use {{ context.app_crate }}_domain::Item;
use {{ context.app_crate }}_domain::ItemPull;
use {{ context.app_crate }}_domain::SyncCursor;
use {{ context.app_crate }}_ports::ItemRepository;
use {{ context.app_crate }}_ports::RepositoryError;

use {{ context.app_crate }}_postgres::PostgresItemRepository;
{% if context.auth_enabled %}use {{ context.app_crate }}_postgres::PostgresUserRepository;
{% endif %}
{% if context.auth_enabled %}use {{ context.app_crate }}_services::ItemService;
use {{ context.app_crate }}_services::UserService;
{% else %}use {{ context.app_crate }}_services::ItemService;
{% endif %}
const OWNER: &str = "postgres-owner";
const SYNC_OWNER: &str = "sync-owner";
const PAGE_OF_ONE: NonZeroUsize = NonZeroUsize::MIN;
const PURGE_LIMIT: NonZeroU32 = NonZeroU32::MIN.saturating_add(99);
const ITEMS: TombstoneTable = TombstoneTable::new(
    "items",
    "SELECT id, owner_id, revision FROM items WHERE deleted_at < $1 \
     ORDER BY deleted_at, id LIMIT $2 FOR UPDATE SKIP LOCKED",
    "DELETE FROM items item USING UNNEST($1::uuid[], $2::uuid[]) AS purged (id, owner_id) \
     WHERE item.id = purged.id AND item.owner_id = purged.owner_id",
);

fn pull(after: SyncCursor, horizon_revision: Option<i64>) -> ItemPull {
    ItemPull {
        after,
        horizon_revision,
        limit: PAGE_OF_ONE,
        device: None,
    }
}

async fn start_pool() -> Result<(baukit_test::PostgresTestContainer, sqlx::PgPool), Box<dyn Error>>
{
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../migrations");
    let fixture = baukit_test::start_postgres_with_owner_migrations(
        &migrations,
        baukit_test::PostgresMigrationOwner::default(){% if context.postgres_owner_create_role %}.with_create_role(){% endif %},
    )
    .await?;
    let owner_url = fixture.owner_connection_url().ok_or("missing owner URL")?;
    let pool = sqlx::PgPool::connect(owner_url).await?;
    Ok((fixture, pool))
}

/// A pull below the purge horizon answers `resync_required`; a resync pass that carries
/// `horizonRevision` pages through every row below it, one row per page.
#[tokio::test]
#[ignore = "requires a reachable Docker daemon; run explicitly for PostgreSQL adapter verification"]
async fn postgres_pull_pages_tombstones_and_guards_the_purge_horizon() -> Result<(), Box<dyn Error>>
{
    let (fixture, pool) = start_pool().await?;
    let repository = PostgresItemRepository::new(pool.clone());
    let service = ItemService::new(Arc::new(repository.clone()), SystemClock, OsSecretRng);
    let kept = service.create(SYNC_OWNER, "kept".to_owned()).await?;
    let second = service.create(SYNC_OWNER, "second".to_owned()).await?;
    let purged = service.create(SYNC_OWNER, "purged".to_owned()).await?;
    service.delete(SYNC_OWNER, purged.id).await?;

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

    let cutoff = jiff::Timestamp::now() + jiff::SignedDuration::from_hours(1);
    purge_tombstones(&pool, &[ITEMS], cutoff, PURGE_LIMIT).await?;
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
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../migrations");
    let fixture = baukit_test::start_postgres_with_owner_migrations(
        &migrations,
        baukit_test::PostgresMigrationOwner::default(){% if context.postgres_owner_create_role %}.with_create_role(){% endif %},
    )
    .await?;
    let owner_url = fixture.owner_connection_url().ok_or("missing owner URL")?;
    let pool = sqlx::PgPool::connect(owner_url).await?;
    let repository = Arc::new(PostgresItemRepository::new(pool.clone()));
    let service = ItemService::new(
        Arc::<PostgresItemRepository>::clone(&repository),
        SystemClock,
        OsSecretRng,
    );
{% if context.auth_enabled %}    let users = UserService::new(Arc::new(PostgresUserRepository::new(
        pool.clone(),
        baukit_erasure::PostgresErasureStore::new(
            pool.clone(),
            baukit_config::Secret::new("test-hash-key-with-at-least-32-bytes".into()),
        )?,
    )));
{% endif %}
    let created = service.create(OWNER, "postgres item".to_owned()).await?;
    assert_eq!(service.get(OWNER, created.id).await?, created);
    assert_eq!(service.list(OWNER).await?, vec![created.clone()]);
    let updated = service
        .update(OWNER, created.id, "updated".to_owned())
        .await?;
    assert_eq!(updated.name, "updated");
    service.delete(OWNER, created.id).await?;
    assert!(service.list(OWNER).await?.is_empty());
    owner_scoping::assert_items_are_owner_scoped(repository.as_ref()).await?;
{% if context.auth_enabled %}
    let first = users.resolve_subject("oidc-subject", None).await?;
    let second = users.resolve_subject("oidc-subject", None).await?;
    assert_eq!(first, second);
{% endif %}
    pool.close().await;
    drop(fixture);
    Ok(())
}

/// Only a second item with the same id is a conflict. The `CHECK` on a blank name also fails in the
/// database, and no caller can settle that by choosing another id.
#[tokio::test]
#[ignore = "requires a reachable Docker daemon; run explicitly for PostgreSQL adapter verification"]
async fn only_a_duplicate_item_id_is_a_conflict() -> Result<(), Box<dyn Error>> {
    let (fixture, pool) = start_pool().await?;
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
    repository.create(item.clone()).await?;

    let duplicate = repository.create(item).await;
    assert!(
        matches!(duplicate, Err(RepositoryError::Conflict)),
        "{duplicate:?}"
    );
    let refused = repository.create(blank).await;
    assert!(
        matches!(refused, Err(RepositoryError::Unavailable(_))),
        "{refused:?}"
    );

    pool.close().await;
    drop(fixture);
    Ok(())
}
