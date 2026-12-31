use std::error::Error;

{% if context.auth_enabled %}use baukit_auth::access::Selection;
{% endif %}use uuid::Uuid;

{% if context.auth_enabled %}use crate::support::sessions;

{% endif %}use {{ context.app_crate }}_domain::DEFAULT_PULL_LIMIT;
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
{% if context.auth_enabled %}        .create(
            &sessions::caller(),
            Item::new(Uuid::now_v7(), "first-owner", "first owner's item")?,
        )
{% else %}        .create(Item::new(
            Uuid::now_v7(),
            "first-owner",
            "first owner's item",
        )?)
{% endif %}        .await?;
{% if context.auth_enabled %}    assert_eq!(
        repository
            .get("second-owner", item.id, Selection::EVERY)
            .await?,
        None
    );
    assert!(
        repository
            .list("second-owner", Selection::EVERY)
            .await?
            .is_empty()
    );
{% else %}    assert_eq!(repository.get("second-owner", item.id).await?, None);
    assert!(repository.list("second-owner").await?.is_empty());
{% endif %}    let overwrite = Item::new(item.id, "second-owner", "overwrite")?;
{% if context.auth_enabled %}    assert_eq!(
        repository.update(&sessions::caller(), overwrite).await?,
        None
    );
    assert!(
        !repository
            .delete(&sessions::caller(), "second-owner", item.id)
            .await?
    );
{% else %}    assert_eq!(repository.update(overwrite).await?, None);
    assert!(!repository.delete("second-owner", item.id).await?);
{% endif %}    assert_eq!(
{% if context.auth_enabled %}        repository
            .get("first-owner", item.id, Selection::EVERY)
            .await?,
{% else %}        repository.get("first-owner", item.id).await?,
{% endif %}        Some(item.clone())
    );
{% if context.auth_enabled %}    assert_eq!(
        repository.list("first-owner", Selection::EVERY).await?,
        vec![item.clone()]
    );
{% else %}    assert_eq!(repository.list("first-owner").await?, vec![item.clone()]);
{% endif %}    assert_pulls_are_owner_scoped(repository, &item).await
}

/// Whether another owner holds an ID changes no answer: update, delete and create act as on an
/// unused ID, and each owner keeps their own item.
pub async fn assert_a_foreign_id_acts_like_an_unused_one(
    repository: &impl ItemRepository,
) -> Result<(), Box<dyn Error>> {
    let (first, second) = ("shared-id-first", "shared-id-second");
    let id = Uuid::now_v7();
{% if context.auth_enabled %}    let item = repository
        .create(&sessions::caller(), Item::new(id, first, "first")?)
        .await?;
{% else %}    let item = repository.create(Item::new(id, first, "first")?).await?;
{% endif %}    for unknown in [id, Uuid::now_v7()] {
        let update = Item::new(unknown, second, "second")?;
{% if context.auth_enabled %}        assert_eq!(
            repository.get(second, unknown, Selection::EVERY).await?,
            None
        );
{% else %}        assert_eq!(repository.get(second, unknown).await?, None);
{% endif %}{% if context.auth_enabled %}        assert_eq!(
            repository
                .update(&sessions::caller(), update.clone())
                .await?,
            None
        );
        assert!(
            !repository
                .delete(&sessions::caller(), second, unknown)
                .await?
        );
        assert_eq!(
            repository
                .create(&sessions::caller(), update.clone())
                .await?,
            update
        );
{% else %}        assert_eq!(repository.update(update.clone()).await?, None);
        assert!(!repository.delete(second, unknown).await?);
        assert_eq!(repository.create(update.clone()).await?, update);
{% endif %}{% if context.auth_enabled %}        assert_eq!(
            repository.get(second, unknown, Selection::EVERY).await?,
            Some(update)
        );
{% else %}        assert_eq!(repository.get(second, unknown).await?, Some(update));
{% endif %}    }
    assert!(repository.delete({% if context.auth_enabled %}&sessions::caller(), {% endif %}second, id).await?);
{% if context.auth_enabled %}    assert_eq!(
        repository.get(first, id, Selection::EVERY).await?,
        Some(item)
    );
{% else %}    assert_eq!(repository.get(first, id).await?, Some(item));
{% endif %}    Ok(())
}

/// A second owner's pull returns none of the first owner's changes, deletions included.
async fn assert_pulls_are_owner_scoped(
    repository: &impl ItemRepository,
    item: &Item,
) -> Result<(), Box<dyn Error>> {
    let deleted = repository
{% if context.auth_enabled %}        .create(
            &sessions::caller(),
            Item::new(Uuid::now_v7(), "first-owner", "deleted item")?,
        )
{% else %}        .create(Item::new(Uuid::now_v7(), "first-owner", "deleted item")?)
{% endif %}        .await?;
{% if context.auth_enabled %}    assert!(
        repository
            .delete(&sessions::caller(), "first-owner", deleted.id)
            .await?
    );
{% else %}    assert!(repository.delete("first-owner", deleted.id).await?);
{% endif %}    let first = repository.pull("first-owner", FROM_ZERO).await?;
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
