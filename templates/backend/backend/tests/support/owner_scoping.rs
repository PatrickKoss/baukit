use std::error::Error;

use uuid::Uuid;

use {{ context.app_crate }}_domain::DEFAULT_PULL_LIMIT;
use {{ context.app_crate }}_domain::Item;
use {{ context.app_crate }}_domain::ItemPull;
use {{ context.app_crate }}_domain::SyncCursor;
use {{ context.app_crate }}_ports::ItemRepository;

const FROM_ZERO: ItemPull = ItemPull {
    after: SyncCursor::after_revision(0),
    horizon_revision: None,
    limit: DEFAULT_PULL_LIMIT,
    device: None,
};

/// A second owner can neither read, list, update nor delete the first owner's item.
pub async fn assert_items_are_owner_scoped(
    repository: &impl ItemRepository,
) -> Result<(), Box<dyn Error>> {
    let item = repository
        .create(Item::new(
            Uuid::now_v7(),
            "first-owner",
            "first owner's item",
        )?)
        .await?;
    assert_eq!(repository.get("second-owner", item.id).await?, None);
    assert!(repository.list("second-owner").await?.is_empty());
    let overwrite = Item::new(item.id, "second-owner", "overwrite")?;
    assert_eq!(repository.update(overwrite).await?, None);
    assert!(!repository.delete("second-owner", item.id).await?);
    assert_eq!(
        repository.get("first-owner", item.id).await?,
        Some(item.clone())
    );
    assert_eq!(repository.list("first-owner").await?, vec![item.clone()]);
    assert_pulls_are_owner_scoped(repository, &item).await
}

/// Whether another owner holds an ID changes no answer: update, delete and create act as on an
/// unused ID, and each owner keeps their own item.
pub async fn assert_a_foreign_id_acts_like_an_unused_one(
    repository: &impl ItemRepository,
) -> Result<(), Box<dyn Error>> {
    let (first, second) = ("shared-id-first", "shared-id-second");
    let id = Uuid::now_v7();
    let item = repository.create(Item::new(id, first, "first")?).await?;
    for unknown in [id, Uuid::now_v7()] {
        let update = Item::new(unknown, second, "second")?;
        assert_eq!(repository.get(second, unknown).await?, None);
        assert_eq!(repository.update(update.clone()).await?, None);
        assert!(!repository.delete(second, unknown).await?);
        assert_eq!(repository.create(update.clone()).await?, update);
        assert_eq!(repository.get(second, unknown).await?, Some(update));
    }
    assert!(repository.delete(second, id).await?);
    assert_eq!(repository.get(first, id).await?, Some(item));
    Ok(())
}

/// A second owner's pull returns none of the first owner's changes, deletions included.
async fn assert_pulls_are_owner_scoped(
    repository: &impl ItemRepository,
    item: &Item,
) -> Result<(), Box<dyn Error>> {
    let deleted = repository
        .create(Item::new(Uuid::now_v7(), "first-owner", "deleted item")?)
        .await?;
    assert!(repository.delete("first-owner", deleted.id).await?);
    let first = repository.pull("first-owner", FROM_ZERO).await?;
    let ids: Vec<Uuid> = first.changes.iter().map(|change| change.id).collect();
    assert_eq!(ids, vec![item.id, deleted.id]);
    assert_eq!(
        first.changes.last().and_then(|change| change.name.as_ref()),
        None
    );
    let second = repository.pull("second-owner", FROM_ZERO).await?;
    assert!(second.changes.is_empty());
    assert!(!second.more);
    assert_eq!(second.next, SyncCursor::after_revision(0));
    Ok(())
}
