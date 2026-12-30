use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use tokio::sync::{Mutex, oneshot};
use uuid::Uuid;

use super::MemberDirectory;
use crate::platform::{
    HubError, OrganizationMember, OrganizationMemberPage, OrganizationRole, SubjectOrganization,
    SubjectOrganizationPage,
};

/// A hub in memory for tests of a product.
///
/// It answers in pages like the hub, counts the calls, and can hold a page back so that a test
/// changes members or delivers events in the middle of a read. Clones share the same members.
#[derive(Clone)]
pub struct FakeDirectory {
    state: Arc<Mutex<State>>,
    calls: Arc<AtomicUsize>,
    page_size: usize,
}

#[derive(Default)]
struct State {
    organizations: BTreeMap<Uuid, BTreeMap<String, OrganizationRole>>,
    refused: BTreeMap<Uuid, HubError>,
    failure: Option<HubError>,
    holds: Vec<Hold>,
}

struct Hold {
    pages_before: usize,
    reached: oneshot::Sender<()>,
    released: oneshot::Receiver<()>,
}

/// A page that waits. The hub has already decided what the page says.
pub struct HeldPage {
    reached: oneshot::Receiver<()>,
    release: oneshot::Sender<()>,
}

impl HeldPage {
    /// Returns once a read has its page and waits to pass it on.
    pub async fn reached(&mut self) {
        let _ = (&mut self.reached).await;
    }

    /// Lets the read go on.
    pub fn release(self) {
        let _ = self.release.send(());
    }
}

impl FakeDirectory {
    /// A hub without organizations that puts up to `page_size` items on a page.
    #[must_use]
    pub fn new(page_size: usize) -> Self {
        Self {
            state: Arc::default(),
            calls: Arc::default(),
            page_size: page_size.max(1),
        }
    }

    /// Gives `subject` access with `role`.
    pub async fn allow(&self, organization: Uuid, subject: &str, role: OrganizationRole) {
        let mut state = self.state.lock().await;
        let members = state.organizations.entry(organization).or_default();
        members.insert(subject.to_owned(), role);
    }

    /// Takes the access of `subject` away.
    pub async fn remove(&self, organization: Uuid, subject: &str) {
        let mut state = self.state.lock().await;
        if let Some(members) = state.organizations.get_mut(&organization) {
            members.remove(subject);
        }
    }

    /// Refuses the members of `organization` with `error` and names it to none of its people, or
    /// answers again with `None`.
    pub async fn refuse(&self, organization: Uuid, error: Option<HubError>) {
        let mut state = self.state.lock().await;
        match error {
            Some(error) => state.refused.insert(organization, error),
            None => state.refused.remove(&organization),
        };
    }

    /// Fails every call with `failure`, or answers again with `None`.
    pub async fn fail_with(&self, failure: Option<HubError>) {
        self.state.lock().await.failure = failure;
    }

    /// Holds back the page after the next `pages_before` pages.
    pub async fn hold_page(&self, pages_before: usize) -> HeldPage {
        let (reached, saw) = oneshot::channel();
        let (release, released) = oneshot::channel();
        self.state.lock().await.holds.push(Hold {
            pages_before,
            reached,
            released,
        });
        HeldPage {
            reached: saw,
            release,
        }
    }

    /// The number of calls so far, refused ones included.
    #[must_use]
    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    async fn answer<K: Ord + ToString, T>(
        &self,
        cursor: Option<&str>,
        entries: impl FnOnce(&State) -> Result<BTreeMap<K, T>, HubError>,
    ) -> Result<(Vec<(K, T)>, Option<String>), HubError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let (page, hold) = {
            let mut state = self.state.lock().await;
            if let Some(failure) = &state.failure {
                return Err(failure.clone());
            }
            let page = entries(&state).map(|entries| self.page(entries, cursor));
            (page, state.take_hold())
        };
        if let Some(hold) = hold {
            let _ = hold.reached.send(());
            let _ = hold.released.await;
        }
        page
    }

    /// The cursor names the last item of the page before, so a change between two pages moves
    /// nobody onto a page that was already read.
    fn page<K: Ord + ToString, T>(
        &self,
        entries: BTreeMap<K, T>,
        cursor: Option<&str>,
    ) -> (Vec<(K, T)>, Option<String>) {
        let mut rest = entries
            .into_iter()
            .filter(|(key, _)| cursor.is_none_or(|cursor| key.to_string().as_str() > cursor));
        let items: Vec<_> = rest.by_ref().take(self.page_size).collect();
        let more = rest.next().is_some();
        let next = items
            .last()
            .filter(|_| more)
            .map(|(key, _)| key.to_string());
        (items, next)
    }
}

impl State {
    fn take_hold(&mut self) -> Option<Hold> {
        self.holds.retain(|hold| !hold.reached.is_closed());
        let due = self.holds.iter().position(|hold| hold.pages_before == 0);
        for hold in &mut self.holds {
            hold.pages_before = hold.pages_before.saturating_sub(1);
        }
        due.map(|index| self.holds.remove(index))
    }
}

impl MemberDirectory for FakeDirectory {
    async fn members(
        &self,
        organization: Uuid,
        cursor: Option<&str>,
    ) -> Result<OrganizationMemberPage, HubError> {
        let (items, next_cursor) = self
            .answer(cursor, |state| {
                if let Some(error) = state.refused.get(&organization) {
                    return Err(error.clone());
                }
                let members = state.organizations.get(&organization);
                members.cloned().ok_or_else(|| HubError::Rejected {
                    status: 404,
                    code: Some("platform_organization_not_found".to_owned()),
                })
            })
            .await?;
        let items = items
            .into_iter()
            .map(|(suite_subject, account_role)| OrganizationMember {
                suite_subject,
                account_role,
            })
            .collect();
        Ok(OrganizationMemberPage { items, next_cursor })
    }

    async fn organizations_for_subject(
        &self,
        subject: &str,
        cursor: Option<&str>,
    ) -> Result<SubjectOrganizationPage, HubError> {
        let (items, next_cursor) = self
            .answer(cursor, |state| {
                Ok(state
                    .organizations
                    .iter()
                    .filter(|(organization, _)| !state.refused.contains_key(organization))
                    .filter_map(|(organization, members)| {
                        Some((*organization, *members.get(subject)?))
                    })
                    .collect())
            })
            .await?;
        let items = items
            .into_iter()
            .map(|(organization_id, account_role)| SubjectOrganization {
                organization_id,
                account_role,
            })
            .collect();
        Ok(SubjectOrganizationPage { items, next_cursor })
    }
}
