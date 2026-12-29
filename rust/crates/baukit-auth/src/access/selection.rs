use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

use super::{Permission, permission::is_resource_name};

/// The most objects of one type that a user can choose for one credential.
pub const MAX_CHOSEN_OBJECTS: usize = 100;

/// Objects that a credential must not be limited to.
#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum ChosenObjectsError {
    /// The type breaks the rules for the resource of a [`Permission`].
    #[error("{0:?} is not the type of an object")]
    InvalidType(String),
    /// The list is empty. Leave the type out instead, because a reader could take the list for "all".
    #[error("no {0} is chosen")]
    NothingChosen(String),
    /// The list is longer than [`MAX_CHOSEN_OBJECTS`].
    #[error("more than {MAX_CHOSEN_OBJECTS} objects of the type {0} are chosen")]
    TooMany(String),
}

/// The objects that the user chose for one credential, by the type of the object.
///
/// Without any type the credential is not limited to objects. As soon as one type is named, the
/// credential may use only the permissions [`within`](Permission::within) a named type, and those
/// only for the chosen objects.
///
/// The JSON form is `{"notebook": ["<uuid>"]}`. Any other form is an error, never "no limit". The ID
/// of a deleted object may stay in the list and matches nothing.
#[derive(Clone, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(try_from = "BTreeMap<String, Vec<Uuid>>")]
pub struct ChosenObjects(BTreeMap<String, Vec<Uuid>>);

impl ChosenObjects {
    /// Checks the types and the number of objects. An object that is named twice counts once.
    ///
    /// # Errors
    ///
    /// Returns [`ChosenObjectsError`] for a type that cannot be one, an empty list and a list that is
    /// too long.
    pub fn new(mut by_type: BTreeMap<String, Vec<Uuid>>) -> Result<Self, ChosenObjectsError> {
        for (object_type, objects) in &mut by_type {
            if !is_resource_name(object_type) {
                return Err(ChosenObjectsError::InvalidType(object_type.clone()));
            }
            objects.sort_unstable();
            objects.dedup();
            if objects.is_empty() {
                return Err(ChosenObjectsError::NothingChosen(object_type.clone()));
            }
            if objects.len() > MAX_CHOSEN_OBJECTS {
                return Err(ChosenObjectsError::TooMany(object_type.clone()));
            }
        }
        Ok(Self(by_type))
    }

    /// Returns whether the credential is not limited to objects.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Returns the IDs of the chosen objects by type, sorted and each once.
    #[must_use]
    pub const fn by_type(&self) -> &BTreeMap<String, Vec<Uuid>> {
        &self.0
    }

    /// Returns the objects for which the credential may use `permission`, or `None` when the
    /// credential is limited to objects and cannot use this permission at all.
    #[must_use]
    pub fn selection(&self, permission: Permission) -> Option<Selection<'_>> {
        self.reach(permission, true)
    }

    /// Returns whether the credential may use `permission` on a route or tool. `applies_selection`
    /// says that the route filters its objects by the [`Selection`]. One that does not is closed to a
    /// credential that is limited to objects.
    #[must_use]
    pub fn supports(&self, permission: Permission, applies_selection: bool) -> bool {
        self.reach(permission, applies_selection).is_some()
    }

    fn reach(&self, permission: Permission, applies_selection: bool) -> Option<Selection<'_>> {
        let chosen = permission
            .object_type()
            .and_then(|object_type| self.0.get(object_type));
        reach(
            !self.is_empty(),
            applies_selection,
            chosen.map(Vec::as_slice),
        )
    }
}

impl TryFrom<BTreeMap<String, Vec<Uuid>>> for ChosenObjects {
    type Error = ChosenObjectsError;

    fn try_from(by_type: BTreeMap<String, Vec<Uuid>>) -> Result<Self, Self::Error> {
        Self::new(by_type)
    }
}

const fn reach(
    is_narrowed: bool,
    applies_selection: bool,
    chosen: Option<&[Uuid]>,
) -> Option<Selection<'_>> {
    if !is_narrowed {
        return Some(Selection::EVERY);
    }
    match chosen {
        Some(objects) if applies_selection => Some(Selection::only(objects)),
        _ => None,
    }
}

/// The objects that one request may touch.
///
/// A repository takes it as a parameter, so a query without the filter does not compile. Filter in
/// SQL, before a `LIMIT`, a count or a cursor:
///
/// ```sql
/// SELECT id, title FROM notes
/// WHERE owner_id = $1 AND ($2::uuid[] IS NULL OR notebook_id = ANY($2))
/// ```
///
/// Bind [`as_sql`](Self::as_sql) to `$2`. A row without a notebook does not match a limited selection.
///
/// ```
/// use baukit_auth::access::Selection;
/// use uuid::Uuid;
///
/// let (work, diary) = (Uuid::from_u128(1), Uuid::from_u128(2));
/// let chosen = [work];
/// assert!(Selection::only(&chosen).allows(work));
/// assert!(!Selection::only(&chosen).allows(diary));
/// assert_eq!(Selection::EVERY.as_sql(), None);
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Selection<'a>(Option<&'a [Uuid]>);

impl<'a> Selection<'a> {
    /// No limit, for the user's own session and for work of the service itself.
    pub const EVERY: Self = Self(None);

    /// Limits a request to `objects`. An empty list allows none.
    #[must_use]
    pub const fn only(objects: &'a [Uuid]) -> Self {
        Self(Some(objects))
    }

    /// Returns the value of the SQL parameter. `None` becomes `NULL` and means no limit.
    #[must_use]
    pub const fn as_sql(self) -> Option<&'a [Uuid]> {
        self.0
    }

    /// Returns whether the request may touch `object`. It answers like the SQL filter.
    ///
    /// For a new object, ask for the container it goes into. For a move, ask for both containers.
    #[must_use]
    pub fn allows(self, object: Uuid) -> bool {
        self.0.is_none_or(|objects| objects.contains(&object))
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use serde_json::json;

    use super::*;

    const TYPES: [&str; 2] = ["notebook", "folder"];
    const NOTES_READ: Permission = Permission::new("notes:read").within("notebook");
    const FILES_READ: Permission = Permission::new("files:read").within("folder");
    const PROFILE_READ: Permission = Permission::new("profile:read");
    const OBJECTS: u128 = 5;

    type ByType = BTreeMap<String, Vec<Uuid>>;

    fn by_type() -> impl Strategy<Value = ByType> {
        prop::collection::btree_map(
            prop::sample::select(TYPES.to_vec()).prop_map(str::to_owned),
            prop::collection::vec((0..OBJECTS).prop_map(Uuid::from_u128), 1..6),
            0..=TYPES.len(),
        )
    }

    /// One bit per object. A set bit takes the object out.
    fn without(wider: &ByType, taken: &BTreeMap<&str, u8>) -> ByType {
        wider
            .iter()
            .map(|(object_type, objects)| {
                let taken = taken.get(object_type.as_str()).copied().unwrap_or_default();
                let left = objects
                    .iter()
                    .copied()
                    .filter(|object| taken >> object.as_u128() & 1 == 0)
                    .collect();
                (object_type.clone(), left)
            })
            .filter(|(_, left): &(String, Vec<Uuid>)| !left.is_empty())
            .collect()
    }

    fn allows(chosen: &ChosenObjects, permission: Permission, object: Uuid) -> bool {
        chosen
            .selection(permission)
            .is_some_and(|selection| selection.allows(object))
    }

    proptest! {
        /// P-57: a credential without chosen objects reaches everything. One with chosen objects
        /// reaches an object only when the type of the permission is named with that object, on a
        /// route that applies the selection. Taking objects or a type away never allows more, as
        /// long as one object is left.
        /// Guards: baukit_auth::access::selection::reach
        /// Guards: baukit_auth::access::selection::ChosenObjects::reach
        /// Guards: baukit_auth::access::selection::ChosenObjects::supports
        /// Guards: baukit_auth::access::selection::Selection::allows
        /// Mutant: crates/baukit-auth/src/access/selection.rs: `!self.is_empty(),` -> `chosen.is_some(),`
        /// Mutant: crates/baukit-auth/src/access/selection.rs: `self.reach(permission, applies_selection).is_some()` -> `self.reach(permission, true).is_some()`
        /// Mutant: crates/baukit-auth/src/access/selection.rs: `is_none_or(|objects| objects.contains(&object))` -> `is_none_or(|objects| !objects.is_empty())`
        #[test]
        fn a_narrower_selection_never_allows_more(
            wider in by_type(),
            taken in prop::collection::btree_map(prop::sample::select(TYPES.to_vec()), any::<u8>(), 0..=2),
        ) {
            let chosen = ChosenObjects::new(wider.clone()).expect("valid objects");
            let narrower = without(&wider, &taken);
            let narrowed = ChosenObjects::new(narrower.clone()).expect("valid objects");
            for permission in [NOTES_READ, FILES_READ, PROFILE_READ] {
                let named = permission.object_type().and_then(|name| wider.get(name));
                prop_assert_eq!(chosen.supports(permission, false), wider.is_empty());
                prop_assert_eq!(chosen.supports(permission, true), wider.is_empty() || named.is_some());
                for object in (0..OBJECTS).map(Uuid::from_u128) {
                    let expected = wider.is_empty() || named.is_some_and(|named| named.contains(&object));
                    prop_assert_eq!(allows(&chosen, permission, object), expected);
                    if !narrower.is_empty() {
                        prop_assert!(!allows(&narrowed, permission, object) || expected);
                    }
                }
            }
            let stored = serde_json::to_value(&chosen).expect("JSON");
            prop_assert_eq!(serde_json::from_value::<ChosenObjects>(stored).expect("stored"), chosen);
        }
    }

    #[test]
    fn unknown_json_is_an_error_and_never_no_limit() {
        let id = Uuid::from_u128(1);
        let accepted: ChosenObjects =
            serde_json::from_value(json!({ "notebook": [id] })).expect("one notebook");
        assert!(!accepted.is_empty());
        assert!(
            serde_json::from_value::<ChosenObjects>(json!({}))
                .expect("no limit")
                .is_empty()
        );
        for unknown in [
            json!(null),
            json!([]),
            json!([id]),
            json!("notebook"),
            json!({ "notebook": null }),
            json!({ "notebook": [] }),
            json!({ "notebook": id }),
            json!({ "notebook": [null] }),
            json!({ "notebook": ["1"] }),
            json!({ "notebook": [{ "id": id }] }),
            json!({ "Notebook": [id] }),
            json!({ "": [id] }),
            json!({ "notebook": [id], "folder": [] }),
        ] {
            assert!(
                serde_json::from_value::<ChosenObjects>(unknown.clone()).is_err(),
                "{unknown}"
            );
        }
    }

    #[test]
    fn a_type_holds_at_most_a_hundred_different_objects() {
        let of = |ids: std::ops::Range<u128>| ids.map(Uuid::from_u128).collect::<Vec<_>>();
        let limit = u128::try_from(MAX_CHOSEN_OBJECTS).expect("fits");
        let chosen =
            |objects| ChosenObjects::new(BTreeMap::from([("notebook".to_owned(), objects)]));
        let twice = [of(0..limit), of(0..limit)].concat();
        let full = chosen(twice).expect("a full list");
        assert_eq!(
            full.selection(NOTES_READ).and_then(Selection::as_sql),
            Some(&of(0..limit)[..])
        );
        assert_eq!(
            chosen(of(0..limit + 1)),
            Err(ChosenObjectsError::TooMany("notebook".to_owned()))
        );
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    const LISTED: usize = 3;

    fn is_reached(
        is_narrowed: bool,
        applies_selection: bool,
        chosen: Option<&[Uuid]>,
        id: Uuid,
    ) -> bool {
        reach(is_narrowed, applies_selection, chosen).is_some_and(|selection| selection.allows(id))
    }

    /// K-26: a credential reaches an object exactly when it is not limited to objects, or the route
    /// applies the selection and the object is in the list. So a shorter list never reaches more, and
    /// no list reaches more than a credential without a limit.
    /// Bounds: lists of 0 to 3 objects, every `u128` ID, both flags, with and without a list, unwind 18.
    /// Guards: baukit_auth::access::selection::reach
    /// Guards: baukit_auth::access::selection::Selection::allows
    /// Mutant: crates/baukit-auth/src/access/selection.rs: `Some(objects) if applies_selection` -> `Some(objects)`
    /// Mutant: crates/baukit-auth/src/access/selection.rs: `if !is_narrowed {` -> `if !is_narrowed || chosen.is_none() {`
    #[kani::proof]
    #[kani::unwind(18)]
    fn an_object_is_reached_iff_nothing_or_the_object_is_chosen() {
        let ids: [u128; LISTED] = kani::any();
        let listed = ids.map(Uuid::from_u128);
        let (shorter, longer): (usize, usize) = (kani::any(), kani::any());
        kani::assume(shorter <= longer && longer <= LISTED);
        let (is_narrowed, applies_selection, is_named): (bool, bool, bool) = kani::any();
        let id: u128 = kani::any();
        let object = Uuid::from_u128(id);

        let longer_list = is_named.then_some(&listed[..longer]);
        let allowed = is_reached(is_narrowed, applies_selection, longer_list, object);
        let is_listed = is_named && ids[..longer].contains(&id);
        assert_eq!(allowed, !is_narrowed || (applies_selection && is_listed));

        let shorter_list = is_named.then_some(&listed[..shorter]);
        let allowed_by_shorter = is_reached(is_narrowed, applies_selection, shorter_list, object);
        assert!(!allowed_by_shorter || allowed);
        kani::cover!(is_narrowed && allowed_by_shorter);
        kani::cover!(is_narrowed && allowed && !allowed_by_shorter);
        kani::cover!(!allowed && is_listed);
    }
}
