use std::collections::{BTreeMap, BTreeSet};

use crate::platform::OrganizationRole;

/// What a write does to one row of the copy.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum RowChange {
    Store(OrganizationRole),
    Delete,
}

/// What happens to a row that holds `stored`, given what the hub lists now.
pub(super) fn row_change(
    stored: Option<OrganizationRole>,
    listed: Option<OrganizationRole>,
) -> Option<RowChange> {
    match (stored, listed) {
        (Some(_), None) => Some(RowChange::Delete),
        (stored, Some(role)) if stored != Some(role) => Some(RowChange::Store(role)),
        _ => None,
    }
}

/// The changes of a complete listing.
///
/// `newer` are the people about whom somebody wrote after the listing started. Their rows stay.
/// Whoever is not in `admitted` loses the row, whatever the hub lists.
pub(super) fn listing_changes<'a>(
    stored: &'a BTreeMap<String, OrganizationRole>,
    listed: &'a BTreeMap<String, OrganizationRole>,
    newer: &BTreeSet<String>,
    admitted: &BTreeSet<String>,
) -> Vec<(&'a str, RowChange)> {
    let people: BTreeSet<&String> = stored.keys().chain(listed.keys()).collect();
    people
        .into_iter()
        .filter(|person| !newer.contains(*person))
        .filter_map(|person| {
            let role = listed.get(person).filter(|_| admitted.contains(person));
            let change = row_change(stored.get(person).copied(), role.copied())?;
            Some((person.as_str(), change))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use OrganizationRole::{Admin, Member};

    fn roles(people: &[(&str, OrganizationRole)]) -> BTreeMap<String, OrganizationRole> {
        people
            .iter()
            .map(|(name, role)| ((*name).to_owned(), *role))
            .collect()
    }

    fn names(people: &[&str]) -> BTreeSet<String> {
        people.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn a_listing_changes_only_rows_that_differ() {
        let stored = roles(&[("gone", Member), ("same", Member), ("promoted", Member)]);
        let listed = roles(&[("new", Member), ("same", Member), ("promoted", Admin)]);
        let admitted = names(&["gone", "new", "promoted", "same"]);
        assert_eq!(
            listing_changes(&stored, &listed, &names(&[]), &admitted),
            [
                ("gone", RowChange::Delete),
                ("new", RowChange::Store(Member)),
                ("promoted", RowChange::Store(Admin)),
            ]
        );
    }

    #[test]
    fn a_listing_leaves_people_alone_whom_somebody_wrote_later() {
        let stored = roles(&[("back", Member)]);
        let listed = roles(&[("left", Member)]);
        let newer = names(&["back", "left"]);
        assert_eq!(listing_changes(&stored, &listed, &newer, &newer), []);
    }

    #[test]
    fn a_listing_stores_nobody_who_is_not_admitted() {
        let stored = roles(&[("stored", Member)]);
        let listed = roles(&[("stored", Member), ("stranger", Member)]);
        assert_eq!(
            listing_changes(&stored, &listed, &names(&[]), &names(&[])),
            [("stored", RowChange::Delete)]
        );
    }
}
