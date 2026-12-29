//! Lets the user limit a credential to chosen objects, such as one notebook.
//!
//! A permission [`within`](crate::access::Permission::within) an object type can be narrowed. The user
//! chooses the objects when they create an API token or change a connected client. The product
//! implements [`SelectableObjects`] over its own rows, for the names in the form and for the check that
//! the user owns what they chose. [`CheckedObjects::check`] is the only way to a new choice.
//!
//! What it means for the handlers of a product:
//!
//! - A route or tool without [`Access::selects`](crate::access::Access::selects) answers
//!   `403 selection_unsupported` to a limited credential. So a product that marks no route shares no more
//!   than the user chose.
//! - A list of a credential that may see no object is empty, not an error.
//! - A read of an object outside the selection is `404`, like that of a missing one.
//! - A new object belongs to a chosen container. The choice names the container, never the new object. An
//!   object without a container cannot be created with a limited credential.
//! - A deleted object stays in the choice and matches nothing. The user removes it.
//!
//! ```
//! use std::collections::BTreeMap;
//!
//! use baukit_auth::{
//!     NewApiToken,
//!     chosen_objects::{CheckedObjects, ObjectCheckError, SelectableObjects},
//! };
//! use jiff::Timestamp;
//! use uuid::Uuid;
//!
//! async fn token_for_one_notebook(
//!     objects: &impl SelectableObjects,
//!     owner_id: Uuid,
//!     notebook_id: Uuid,
//!     expires_at: Timestamp,
//! ) -> Result<NewApiToken, ObjectCheckError> {
//!     let wanted = BTreeMap::from([("notebook".to_owned(), vec![notebook_id])]);
//!     let checked = CheckedObjects::check(objects, owner_id, wanted).await?;
//!     Ok(NewApiToken::new("Backup", ["notes:read"], expires_at).with_resources(checked))
//! }
//! ```

use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    fmt,
    future::Future,
};

use thiserror::Error;
use uuid::Uuid;

use crate::{
    access::{ChosenObjects, ChosenObjectsError, Permission},
    client_grant::{LimitChange, adapter_error::AdapterError},
};

mod unsupported;

pub use unsupported::{SELECTION_UNSUPPORTED_CODE, SelectionUnsupported};

/// Reference PostgreSQL migration of the `resources` column of API tokens.
///
/// Copy it into a product migration after [`POSTGRES_API_TOKENS_MIGRATION_SQL`](crate::POSTGRES_API_TOKENS_MIGRATION_SQL).
#[cfg(feature = "sqlx-postgres")]
pub const POSTGRES_CHOSEN_OBJECTS_MIGRATION_SQL: &str =
    include_str!("../migrations/0010_baukit_auth_chosen_objects.sql");

/// Error code of a choice that a credential cannot have.
pub const INVALID_RESOURCES_CODE: &str = "invalid_resources";
/// The most objects on one page of [`SelectableObjects::page`].
pub const SELECTABLE_PAGE_SIZE: usize = 50;

/// An object that the user can choose.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SelectableObject {
    /// Identifies the object.
    pub id: Uuid,
    /// The name that its owner gave it.
    pub name: String,
}

/// One page of objects, newest first.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SelectablePage {
    /// At most [`SELECTABLE_PAGE_SIZE`] objects.
    pub items: Vec<SelectableObject>,
    /// Where the next page starts, or `None` on the last page. Only the adapter reads it.
    pub next_cursor: Option<String>,
}

/// Which page of objects the user asks for.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SelectableQuery<'a> {
    /// A part of the name, or `None` for every object.
    pub search: Option<&'a str>,
    /// The [`SelectablePage::next_cursor`] of the page before.
    pub cursor: Option<&'a str>,
}

/// A [`SelectableObjects`] adapter gave no answer.
#[derive(Clone, Debug)]
pub enum SelectableObjectsError {
    /// The cursor is not one of this adapter.
    InvalidCursor,
    /// The objects could not be read. The display text never includes the source.
    Storage(StorageFailure),
}

/// Why the objects could not be read.
#[derive(Clone, Debug)]
pub struct StorageFailure(AdapterError);

impl SelectableObjectsError {
    /// Keeps the error of an adapter as the source.
    pub fn new(error: impl Into<Box<dyn Error + Send + Sync>>) -> Self {
        Self::Storage(StorageFailure(AdapterError::new(error)))
    }
}

impl fmt::Display for SelectableObjectsError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::InvalidCursor => "the cursor is not valid",
            Self::Storage(_) => "the objects could not be read",
        })
    }
}

impl Error for SelectableObjectsError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::InvalidCursor => None,
            Self::Storage(failure) => Some(failure.0.as_source()),
        }
    }
}

/// The objects of a product that a credential can be limited to.
///
/// Each method names the owner and leaves out an object of another account and a deleted one. An object
/// type that the adapter does not know has no objects.
pub trait SelectableObjects: Send + Sync + 'static {
    /// Returns those of `ids` that exist, in any order.
    fn named(
        &self,
        owner_id: Uuid,
        object_type: &str,
        ids: &[Uuid],
    ) -> impl Future<Output = Result<Vec<SelectableObject>, SelectableObjectsError>> + Send;

    /// Returns one page of the objects of a type, newest first.
    fn page(
        &self,
        owner_id: Uuid,
        object_type: &str,
        query: SelectableQuery<'_>,
    ) -> impl Future<Output = Result<SelectablePage, SelectableObjectsError>> + Send;
}

/// A credential cannot have these chosen objects. It does not say which object is wrong, because that
/// would tell whether an object of another account exists.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
#[error(
    "choose 1 to 100 of your own objects for each type, and only types that a permission of the credential uses"
)]
pub struct InvalidResources;

impl From<ChosenObjectsError> for InvalidResources {
    fn from(_: ChosenObjectsError) -> Self {
        Self
    }
}

/// Failure of [`CheckedObjects::check`].
#[derive(Debug, Error)]
pub enum ObjectCheckError {
    /// No type is named, or a list is empty or too long.
    #[error(transparent)]
    Invalid(#[from] InvalidResources),
    /// The product could not read its objects.
    #[error(transparent)]
    Storage(#[from] SelectableObjectsError),
}

/// Objects that the user chose, compared with what they own.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CheckedObjects {
    chosen: ChosenObjects,
    unknown: Vec<(String, Uuid)>,
}

impl CheckedObjects {
    /// Looks each object up in `objects`.
    ///
    /// An object that the account does not have refuses a new token, and the change of a client that did
    /// not store it before. So the user can change a client that still names a deleted object.
    ///
    /// # Errors
    ///
    /// Returns [`ObjectCheckError::Invalid`] for a map without a type, an empty list, more than
    /// [`MAX_CHOSEN_OBJECTS`](crate::access::MAX_CHOSEN_OBJECTS) objects of one type and a malformed type,
    /// and [`ObjectCheckError::Storage`] when `objects` fails.
    pub async fn check(
        objects: &impl SelectableObjects,
        owner_id: Uuid,
        by_type: BTreeMap<String, Vec<Uuid>>,
    ) -> Result<Self, ObjectCheckError> {
        let chosen = ChosenObjects::new(by_type).map_err(InvalidResources::from)?;
        if chosen.is_empty() {
            return Err(InvalidResources.into());
        }
        let mut unknown = Vec::new();
        for (object_type, ids) in chosen.by_type() {
            let named = objects.named(owner_id, object_type, ids).await?;
            let known: BTreeSet<_> = named.into_iter().map(|object| object.id).collect();
            let missing = ids.iter().filter(|id| !known.contains(id));
            unknown.extend(missing.map(|id| (object_type.clone(), *id)));
        }
        Ok(Self { chosen, unknown })
    }

    /// The objects for a credential that stored `stored` and may use permissions of `types`.
    fn accepted(
        self,
        stored: &ChosenObjects,
        types: &BTreeSet<String>,
    ) -> Result<ChosenObjects, InvalidResources> {
        let is_kept = |(object_type, id): &(String, Uuid)| {
            stored
                .by_type()
                .get(object_type)
                .is_some_and(|ids| ids.contains(id))
        };
        if self.unknown.iter().all(is_kept) {
            usable(self.chosen, types)
        } else {
            Err(InvalidResources)
        }
    }
}

/// A type that no permission uses is refused and never dropped, because the credential would reach every
/// object again without its last type.
fn usable(
    chosen: ChosenObjects,
    types: &BTreeSet<String>,
) -> Result<ChosenObjects, InvalidResources> {
    if chosen.by_type().keys().all(|named| types.contains(named)) {
        Ok(chosen)
    } else {
        Err(InvalidResources)
    }
}

/// What a change of a client does with its chosen objects.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ResourcesChange {
    wanted: LimitChange<CheckedObjects>,
    types: BTreeSet<String>,
}

impl ResourcesChange {
    /// Keeps the chosen objects.
    #[must_use]
    pub fn keep() -> Self {
        Self::default()
    }

    /// Takes the limit away, so the client reaches every object again.
    #[must_use]
    pub fn every() -> Self {
        Self::from(LimitChange::Remove)
    }

    /// Limits the client to exactly these objects.
    #[must_use]
    pub fn set(objects: CheckedObjects) -> Self {
        Self::from(LimitChange::Set(objects))
    }

    /// Sets the object types that the permissions of the change use. The service does it.
    #[must_use]
    pub fn with_types(mut self, types: BTreeSet<String>) -> Self {
        self.types = types;
        self
    }

    /// Returns the chosen objects after the change of a client that stored `stored`.
    ///
    /// Every [`ClientGrantStore`](crate::client_grant::ClientGrantStore) uses it, with the row locked.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidResources`] when the client would name a type that none of its permissions uses,
    /// also when the change only takes permissions away, and for an object that the account does not have
    /// and the client did not store.
    pub fn applied_to(self, stored: &ChosenObjects) -> Result<ChosenObjects, InvalidResources> {
        match self.wanted {
            LimitChange::Keep => usable(stored.clone(), &self.types),
            LimitChange::Remove => Ok(ChosenObjects::default()),
            LimitChange::Set(objects) => objects.accepted(stored, &self.types),
        }
    }
}

impl From<LimitChange<CheckedObjects>> for ResourcesChange {
    fn from(wanted: LimitChange<CheckedObjects>) -> Self {
        Self {
            wanted,
            types: BTreeSet::new(),
        }
    }
}

/// The object type of each permission of a product that has one.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct Narrowable(BTreeMap<String, String>);

impl Narrowable {
    pub(crate) fn new(permissions: &[Permission]) -> Self {
        let typed = permissions.iter().filter_map(|permission| {
            let object_type = permission.object_type()?;
            Some((permission.as_str().to_owned(), object_type.to_owned()))
        });
        Self(typed.collect())
    }

    pub(crate) fn types_of(&self, permissions: &BTreeSet<String>) -> BTreeSet<String> {
        permissions
            .iter()
            .filter_map(|permission| self.0.get(permission).cloned())
            .collect()
    }

    /// The chosen objects of a new credential, which has stored nothing before.
    pub(crate) fn chosen_for(
        &self,
        wanted: Option<CheckedObjects>,
        permissions: &BTreeSet<String>,
    ) -> Result<ChosenObjects, InvalidResources> {
        wanted.map_or_else(
            || Ok(ChosenObjects::default()),
            |objects| objects.accepted(&ChosenObjects::default(), &self.types_of(permissions)),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::future::ready;

    use super::*;

    const OWN: Uuid = Uuid::from_u128(1);
    const OTHER: Uuid = Uuid::from_u128(2);
    const DELETED: Uuid = Uuid::from_u128(3);
    const FOREIGN: Uuid = Uuid::from_u128(4);
    const NOTES_READ: Permission = Permission::new("notes:read").within("notebook");
    const NOTES_WRITE: Permission = Permission::new("notes:write").within("notebook");
    const PROFILE_READ: Permission = Permission::new("profile:read");

    struct Notebooks;

    impl SelectableObjects for Notebooks {
        fn named(
            &self,
            _: Uuid,
            object_type: &str,
            ids: &[Uuid],
        ) -> impl Future<Output = Result<Vec<SelectableObject>, SelectableObjectsError>> + Send
        {
            let known = ids
                .iter()
                .filter(|id| object_type == "notebook" && [OWN, OTHER].contains(id))
                .map(|id| SelectableObject {
                    id: *id,
                    name: "Notes".to_owned(),
                });
            ready(Ok(known.collect()))
        }

        fn page(
            &self,
            _: Uuid,
            _: &str,
            _: SelectableQuery<'_>,
        ) -> impl Future<Output = Result<SelectablePage, SelectableObjectsError>> + Send {
            ready(Ok(SelectablePage::default()))
        }
    }

    fn by_type(object_type: &str, ids: &[Uuid]) -> BTreeMap<String, Vec<Uuid>> {
        BTreeMap::from([(object_type.to_owned(), ids.to_vec())])
    }

    async fn checked(ids: &[Uuid]) -> Result<CheckedObjects, ObjectCheckError> {
        CheckedObjects::check(&Notebooks, Uuid::nil(), by_type("notebook", ids)).await
    }

    fn stored(ids: &[Uuid]) -> ChosenObjects {
        ChosenObjects::new(by_type("notebook", ids)).expect("chosen objects")
    }

    fn names(permissions: &[Permission]) -> BTreeSet<String> {
        let names = permissions.iter().map(|permission| permission.as_str());
        names.map(str::to_owned).collect()
    }

    fn narrowable() -> Narrowable {
        Narrowable::new(&[NOTES_READ, NOTES_WRITE, PROFILE_READ])
    }

    fn after(
        change: ResourcesChange,
        permissions: &[Permission],
        before: &ChosenObjects,
    ) -> Result<ChosenObjects, InvalidResources> {
        change
            .with_types(narrowable().types_of(&names(permissions)))
            .applied_to(before)
    }

    #[tokio::test]
    async fn an_empty_choice_is_refused_and_never_means_every_object() {
        let too_many: Vec<_> = (0..101).map(Uuid::from_u128).collect();
        for refused in [
            BTreeMap::new(),
            by_type("notebook", &[]),
            by_type("notebook", &too_many),
            by_type("Note book", &[OWN]),
        ] {
            let answer = CheckedObjects::check(&Notebooks, Uuid::nil(), refused).await;
            assert!(matches!(answer, Err(ObjectCheckError::Invalid(_))));
        }
    }

    #[tokio::test]
    async fn a_new_token_takes_only_own_objects_of_a_type_that_it_uses()
    -> Result<(), ObjectCheckError> {
        let new = |wanted: CheckedObjects, permissions: &[Permission]| {
            narrowable().chosen_for(Some(wanted), &names(permissions))
        };
        let both = [NOTES_READ, PROFILE_READ];
        assert_eq!(new(checked(&[OWN]).await?, &both), Ok(stored(&[OWN])));
        assert_eq!(
            new(checked(&[OWN]).await?, &[PROFILE_READ]),
            Err(InvalidResources)
        );
        for unknown in [DELETED, FOREIGN] {
            let wanted = checked(&[OWN, unknown]).await?;
            assert_eq!(new(wanted, &both), Err(InvalidResources));
        }
        let folders = by_type("folder", &[OWN]);
        let folders = CheckedObjects::check(&Notebooks, Uuid::nil(), folders).await?;
        assert_eq!(new(folders, &both), Err(InvalidResources));
        assert_eq!(
            narrowable().chosen_for(None, &names(&both)),
            Ok(ChosenObjects::default())
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_change_keeps_a_deleted_object_but_takes_no_new_unknown_one()
    -> Result<(), ObjectCheckError> {
        let before = stored(&[OWN, DELETED]);
        let read = [NOTES_READ];
        let kept = ResourcesChange::set(checked(&[OTHER, DELETED]).await?);
        assert_eq!(after(kept, &read, &before), Ok(stored(&[OTHER, DELETED])));
        let foreign = ResourcesChange::set(checked(&[DELETED, FOREIGN]).await?);
        assert_eq!(after(foreign, &read, &before), Err(InvalidResources));
        assert_eq!(
            after(ResourcesChange::keep(), &read, &before),
            Ok(before.clone())
        );
        assert_eq!(
            after(ResourcesChange::every(), &read, &before),
            Ok(ChosenObjects::default())
        );
        Ok(())
    }

    #[test]
    fn a_change_that_takes_the_last_permission_of_a_chosen_type_is_refused() {
        let before = stored(&[OWN]);
        let keep = ResourcesChange::keep;
        assert_eq!(after(keep(), &[NOTES_WRITE], &before), Ok(before.clone()));
        for left in [&[] as &[Permission], &[PROFILE_READ]] {
            assert_eq!(after(keep(), left, &before), Err(InvalidResources));
            assert_eq!(
                after(ResourcesChange::every(), left, &before),
                Ok(ChosenObjects::default())
            );
            assert_eq!(
                after(keep(), left, &ChosenObjects::default()),
                Ok(ChosenObjects::default())
            );
        }
    }
}
