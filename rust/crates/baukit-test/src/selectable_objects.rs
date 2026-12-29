use std::{
    error::Error,
    future::ready,
    sync::{Mutex, MutexGuard, PoisonError},
};

use baukit_auth::chosen_objects::{
    SELECTABLE_PAGE_SIZE, SelectableObject, SelectableObjects, SelectableObjectsError,
    SelectablePage, SelectableQuery, StorageFailure,
};
use uuid::Uuid;

/// In-memory [`SelectableObjects`] for tests that limit a credential to chosen objects.
///
/// The object that was inserted last is the newest. A search ignores the case of ASCII letters.
///
/// ```
/// use baukit_auth::chosen_objects::SelectableObjects as _;
/// use baukit_test::InMemorySelectableObjects;
/// use uuid::Uuid;
///
/// # async fn example() -> Result<(), Box<dyn std::error::Error>> {
/// let objects = InMemorySelectableObjects::new();
/// let (alice, bob) = (Uuid::now_v7(), Uuid::now_v7());
/// let notebook = objects.insert(alice, "notebook", "Recipes");
///
/// assert_eq!(objects.named(alice, "notebook", &[notebook]).await?.len(), 1);
/// assert!(objects.named(bob, "notebook", &[notebook]).await?.is_empty());
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Default)]
pub struct InMemorySelectableObjects {
    rows: Mutex<Vec<Row>>,
    failure: Mutex<Option<StorageFailure>>,
}

#[derive(Debug)]
struct Row {
    owner_id: Uuid,
    object_type: String,
    object: SelectableObject,
}

impl Row {
    fn is_of(&self, owner_id: Uuid, object_type: &str) -> bool {
        self.owner_id == owner_id && self.object_type == object_type
    }
}

impl InMemorySelectableObjects {
    /// Creates an account store without objects.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a new object and returns its id.
    pub fn insert(&self, owner_id: Uuid, object_type: &str, name: &str) -> Uuid {
        let id = Uuid::now_v7();
        self.lock().push(Row {
            owner_id,
            object_type: object_type.to_owned(),
            object: SelectableObject {
                id,
                name: name.to_owned(),
            },
        });
        id
    }

    /// Deletes an object.
    pub fn remove(&self, id: Uuid) {
        self.lock().retain(|row| row.object.id != id);
    }

    /// Makes every later read fail. `error` is the source of the failure.
    pub fn fail_with(&self, error: impl Into<Box<dyn Error + Send + Sync>>) {
        if let SelectableObjectsError::Storage(failure) = SelectableObjectsError::new(error) {
            *self.failure.lock().unwrap_or_else(PoisonError::into_inner) = Some(failure);
        }
    }

    fn check(&self) -> Result<(), SelectableObjectsError> {
        let failure = self.failure.lock().unwrap_or_else(PoisonError::into_inner);
        failure.clone().map_or(Ok(()), |failure| {
            Err(SelectableObjectsError::Storage(failure))
        })
    }

    fn lock(&self) -> MutexGuard<'_, Vec<Row>> {
        self.rows.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn page_of(
        &self,
        owner_id: Uuid,
        object_type: &str,
        query: SelectableQuery<'_>,
    ) -> Result<SelectablePage, SelectableObjectsError> {
        self.check()?;
        let rows = self.lock();
        let end = match query.cursor {
            None => rows.len(),
            Some(cursor) => rows
                .iter()
                .position(|row| row.object.id.to_string() == cursor)
                .ok_or(SelectableObjectsError::InvalidCursor)?,
        };
        let wanted = query.search.unwrap_or_default().to_ascii_lowercase();
        let mut items: Vec<_> = rows
            .iter()
            .take(end)
            .rev()
            .filter(|row| row.is_of(owner_id, object_type))
            .map(|row| row.object.clone())
            .filter(|object| object.name.to_ascii_lowercase().contains(&wanted))
            .take(SELECTABLE_PAGE_SIZE + 1)
            .collect();
        let has_more = items.len() > SELECTABLE_PAGE_SIZE;
        items.truncate(SELECTABLE_PAGE_SIZE);
        let last = items.last().filter(|_| has_more);
        Ok(SelectablePage {
            next_cursor: last.map(|object| object.id.to_string()),
            items,
        })
    }
}

impl SelectableObjects for InMemorySelectableObjects {
    fn named(
        &self,
        owner_id: Uuid,
        object_type: &str,
        ids: &[Uuid],
    ) -> impl Future<Output = Result<Vec<SelectableObject>, SelectableObjectsError>> + Send {
        let rows = self.lock();
        let named = rows
            .iter()
            .filter(|row| row.is_of(owner_id, object_type) && ids.contains(&row.object.id))
            .map(|row| row.object.clone());
        ready(self.check().map(|()| named.collect()))
    }

    fn page(
        &self,
        owner_id: Uuid,
        object_type: &str,
        query: SelectableQuery<'_>,
    ) -> impl Future<Output = Result<SelectablePage, SelectableObjectsError>> + Send {
        ready(self.page_of(owner_id, object_type, query))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pages_show_each_own_object_once_with_the_newest_first()
    -> Result<(), SelectableObjectsError> {
        let objects = InMemorySelectableObjects::new();
        let (alice, bob) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let mut newest_first: Vec<_> = (0..60)
            .map(|number| objects.insert(alice, "notebook", &format!("Notes {number}")))
            .collect();
        newest_first.reverse();
        objects.insert(bob, "notebook", "Notes of Bob");

        let first = objects.page(alice, "notebook", SelectableQuery::default());
        let first = first.await?;
        assert_eq!(first.items.len(), SELECTABLE_PAGE_SIZE);
        let next = SelectableQuery {
            cursor: first.next_cursor.as_deref(),
            search: None,
        };
        let second = objects.page(alice, "notebook", next).await?;
        assert_eq!(second.next_cursor, None);
        let seen: Vec<_> = first.items.iter().chain(&second.items).collect();
        assert!(seen.iter().map(|object| object.id).eq(newest_first));

        let search = SelectableQuery {
            search: Some("notes 59"),
            cursor: None,
        };
        assert_eq!(
            objects.page(alice, "notebook", search).await?.items.len(),
            1
        );
        let malformed = SelectableQuery {
            cursor: Some("?"),
            search: None,
        };
        assert!(matches!(
            objects.page(alice, "notebook", malformed).await,
            Err(SelectableObjectsError::InvalidCursor)
        ));

        objects.fail_with("the store is down");
        let page = objects.page(alice, "notebook", SelectableQuery::default());
        assert!(matches!(
            page.await,
            Err(SelectableObjectsError::Storage(_))
        ));
        assert!(objects.named(alice, "notebook", &[]).await.is_err());
        Ok(())
    }
}
