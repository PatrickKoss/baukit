use uuid::Uuid;

use super::{ChosenObjects, Permission};

/// The objects that a write touches with one permission.
///
/// An object is what the permission is [`within`](Permission::within): the notebook of a note, not the
/// note. A move touches both notebooks. A note that is or was in no notebook touches an empty list, and
/// a credential with chosen objects cannot write it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Touches<'a> {
    permission: Permission,
    objects: &'a [Uuid],
}

impl<'a> Touches<'a> {
    /// Names the objects that the write uses `permission` for. Read them from the rows that the write
    /// changed, not from the request.
    #[must_use]
    pub const fn new(permission: Permission, objects: &'a [Uuid]) -> Self {
        Self {
            permission,
            objects,
        }
    }

    pub(crate) const fn permission(&self) -> Permission {
        self.permission
    }
}

/// Why a write does not fit the chosen objects of its credential.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum NotChosen {
    /// These permissions cannot be limited to the chosen objects.
    Unsupported(Vec<String>),
    /// The write touches an object that is not chosen.
    Outside,
}

impl ChosenObjects {
    /// Checks a write that needs `needed` and touches `touched`. A write that names no object for one of
    /// its permissions fails when the credential is limited.
    pub(crate) fn check(&self, needed: &[&str], touched: &[Touches<'_>]) -> Result<(), NotChosen> {
        if self.is_empty() {
            return Ok(());
        }
        let closed: Vec<_> = needed
            .iter()
            .filter(|needed| !self.names_objects(needed, touched))
            .map(|&needed| needed.to_owned())
            .collect();
        if needed.is_empty() || !closed.is_empty() {
            return Err(NotChosen::Unsupported(closed));
        }
        if touched.iter().all(|touches| self.holds(touches)) {
            Ok(())
        } else {
            Err(NotChosen::Outside)
        }
    }

    fn names_objects(&self, needed: &str, touched: &[Touches<'_>]) -> bool {
        let mut named = touched
            .iter()
            .filter(|touches| touches.permission.as_str() == needed)
            .peekable();
        named.peek().is_some()
            && named.all(|touches| {
                !touches.objects.is_empty() && self.supports(touches.permission, true)
            })
    }

    fn holds(&self, touches: &Touches<'_>) -> bool {
        self.selection(touches.permission).is_some_and(|selection| {
            touches
                .objects
                .iter()
                .all(|object| selection.allows(*object))
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    const NOTES_WRITE: Permission = Permission::new("notes:write").within("notebook");
    const NOTES_DELETE: Permission = Permission::new("notes:delete").within("notebook");
    const FILES_WRITE: Permission = Permission::new("files:write").within("folder");
    const CREDITS_SPEND: Permission = Permission::new("credits:spend");
    const WORK: Uuid = Uuid::from_u128(1);
    const DIARY: Uuid = Uuid::from_u128(2);

    fn check(chosen: &ChosenObjects, touched: &[Touches<'_>]) -> Result<(), NotChosen> {
        let needed: Vec<_> = touched
            .iter()
            .map(|touches| touches.permission.as_str())
            .collect();
        chosen.check(&needed, touched)
    }

    fn unsupported(permissions: &[Permission]) -> Result<(), NotChosen> {
        Err(NotChosen::Unsupported(
            permissions
                .iter()
                .map(|permission| permission.as_str().to_owned())
                .collect(),
        ))
    }

    #[test]
    fn a_limited_write_names_only_chosen_objects_and_names_them_all() {
        let chosen =
            ChosenObjects::new(BTreeMap::from([("notebook".to_owned(), vec![WORK])])).expect("one");
        let work = Touches::new(NOTES_WRITE, &[WORK]);
        assert_eq!(check(&chosen, &[work]), Ok(()));
        assert_eq!(
            check(&chosen, &[work, Touches::new(NOTES_DELETE, &[WORK])]),
            Ok(())
        );
        for outside in [
            &[Touches::new(NOTES_WRITE, &[DIARY])][..],
            &[Touches::new(NOTES_WRITE, &[WORK, DIARY])],
            &[work, Touches::new(NOTES_WRITE, &[DIARY])],
        ] {
            assert_eq!(check(&chosen, outside), Err(NotChosen::Outside));
        }
        for closed in [
            Touches::new(NOTES_WRITE, &[]),
            Touches::new(FILES_WRITE, &[WORK]),
            Touches::new(CREDITS_SPEND, &[WORK]),
        ] {
            let expected = unsupported(&[closed.permission]);
            assert_eq!(check(&chosen, &[closed]), expected);
        }
        assert_eq!(
            check(&chosen, &[work, Touches::new(NOTES_WRITE, &[])]),
            unsupported(&[NOTES_WRITE, NOTES_WRITE]),
            "a move out of every notebook"
        );
        assert_eq!(
            chosen.check(&["notes:write"], &[]),
            unsupported(&[NOTES_WRITE])
        );
        assert_eq!(chosen.check(&[], &[]), unsupported(&[]));
    }

    #[test]
    fn a_credential_without_chosen_objects_needs_no_names() {
        let every = ChosenObjects::default();
        assert_eq!(every.check(&["credits:spend"], &[]), Ok(()));
        assert_eq!(check(&every, &[Touches::new(NOTES_WRITE, &[])]), Ok(()));
    }
}
