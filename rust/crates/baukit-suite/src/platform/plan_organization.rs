use baukit_core::clock::{Clock, SystemClock};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
};
use uuid::Uuid;

use super::*;

/// How long a fetched organization grant or confirmed membership stays cached.
pub const ORGANIZATION_CACHE_TTL_SECONDS: i64 = 60;
/// The request header that names the organization a request acts for.
pub const ORGANIZATION_HEADER: &str = "x-organization-id";
const MAX_MEMBERSHIP_PAGES: usize = 100;
/// How often `refresh` asks for the summary when an event overtakes the answer.
const SUMMARY_ATTEMPTS: usize = 2;

/// Who a feature check is for.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FeatureSubject {
    /// The suite account's own plan. `None` answers `suite_identity_missing`.
    Account(Option<String>),
    /// A member acting for an organization: the organization's grant, once the
    /// hub confirms the membership.
    Member {
        organization_id: Uuid,
        suite_subject: Option<String>,
    },
    /// An API token or worker owned by the organization, with no suite subject.
    Organization(Uuid),
}
impl From<Option<&str>> for FeatureSubject {
    fn from(subject: Option<&str>) -> Self {
        Self::Account(subject.map(Into::into))
    }
}

/// The organization an entitlement belongs to.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EntitlementOrganization {
    pub organization_id: Uuid,
    pub name: Option<String>,
}

/// An organization's tier and features from the hub. A suspended organization
/// keeps its tier and has no features.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OrganizationEntitlement {
    pub organization: EntitlementOrganization,
    pub tier: String,
    pub features: Vec<String>,
    pub revision: u64,
}

/// What `require_feature` granted, for either subject.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FeatureGrant {
    pub tier: String,
    pub features: Vec<String>,
    pub revision: u64,
    /// `None` for an account's own plan.
    pub organization_id: Option<Uuid>,
}
impl FeatureGrant {
    pub fn has_feature(&self, feature: &str) -> bool {
        self.features.iter().any(|granted| granted == feature)
    }
}
impl From<AccountEntitlement> for FeatureGrant {
    fn from(entitlement: AccountEntitlement) -> Self {
        Self {
            tier: entitlement.tier,
            features: entitlement.features,
            revision: entitlement.revision,
            organization_id: entitlement
                .organization
                .map(|organization| organization.organization_id),
        }
    }
}
impl From<OrganizationEntitlement> for FeatureGrant {
    fn from(entitlement: OrganizationEntitlement) -> Self {
        Self {
            tier: entitlement.tier,
            features: entitlement.features,
            revision: entitlement.revision,
            organization_id: Some(entitlement.organization.organization_id),
        }
    }
}

/// The hub reads behind organization subjects: the summary for the grant and
/// the subject's organizations for membership.
pub trait OrganizationGrants: OrganizationDirectory {
    fn subject_organizations(
        &self,
        suite_subject: &str,
        cursor: Option<&str>,
    ) -> impl Future<Output = Result<SubjectOrganizationPage, OrganizationError>> + Send;

    /// `subject_organizations` plus the hub's Lamport clock at the answer, for
    /// MembershipCache trace validation. Only a hub that logs
    /// `MembershipHubTrace` knows the clock, so the default returns `None`.
    /// `HubOrganizations` reads it from the answer's `tracestate` in a trace
    /// build.
    fn subject_organizations_traced(
        &self,
        suite_subject: &str,
        cursor: Option<&str>,
    ) -> impl Future<Output = Result<(SubjectOrganizationPage, Option<u64>), OrganizationError>> + Send
    where
        Self: Sync,
    {
        async move {
            self.subject_organizations(suite_subject, cursor)
                .await
                .map(|page| (page, None))
        }
    }
}
impl<K: baukit_resilience::Clock + 'static> OrganizationGrants for HubOrganizations<K> {
    async fn subject_organizations(
        &self,
        suite_subject: &str,
        cursor: Option<&str>,
    ) -> Result<SubjectOrganizationPage, OrganizationError> {
        self.organizations_for_subject(suite_subject, cursor).await
    }
    async fn subject_organizations_traced(
        &self,
        suite_subject: &str,
        cursor: Option<&str>,
    ) -> Result<(SubjectOrganizationPage, Option<u64>), OrganizationError> {
        self.organizations_for_subject_traced(suite_subject, cursor)
            .await
    }
}

/// The grants of a `HubAccountPlan` without organization support, which never reads them.
pub enum NoOrganizationGrants {}
impl OrganizationDirectory for NoOrganizationGrants {
    async fn summary(&self, _: Uuid) -> Result<OrganizationSummary, OrganizationError> {
        match *self {}
    }
}
impl OrganizationGrants for NoOrganizationGrants {
    async fn subject_organizations(
        &self,
        _: &str,
        _: Option<&str>,
    ) -> Result<SubjectOrganizationPage, OrganizationError> {
        match *self {}
    }
}

/// The cache subject of an organization grant in the `EntitlementCache`. It is
/// stored under [`organization_cache_product`], so it never meets an account's key.
pub fn organization_cache_subject(organization_id: Uuid) -> String {
    format!("organization:{organization_id}")
}

/// The cache product key of organization grants. Product ids never hold `/`,
/// so no account snapshot shares it, whatever its suite subject.
pub fn organization_cache_product(product_id: &str) -> String {
    format!("{product_id}/organizations")
}

impl OrganizationRole {
    /// Whether a member with this role may act where `required` is asked for.
    /// Owners pass every check, admins pass `Admin` and `Member`, and `Billing`
    /// passes only `Billing`.
    pub fn satisfies(self, required: OrganizationRole) -> bool {
        match self {
            Self::Owner => true,
            Self::Admin => matches!(required, Self::Admin | Self::Member),
            Self::Billing => required == Self::Billing,
            Self::Member => required == Self::Member,
        }
    }
}

/// A product-supplied answer to "may this subject act for this organization",
/// used by `StandaloneAccountPlan`, which has no hub directory.
pub trait OrganizationMembership: Send + Sync + 'static {
    fn role(
        &self,
        organization_id: Uuid,
        suite_subject: &str,
    ) -> impl Future<Output = Result<Option<OrganizationRole>, PlanError>> + Send;
}

/// Standalone membership for a product without organizations: nobody is a member.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoOrganizationMembers;
impl OrganizationMembership for NoOrganizationMembers {
    async fn role(&self, _: Uuid, _: &str) -> Result<Option<OrganizationRole>, PlanError> {
        Ok(None)
    }
}

type MemberKey = (Uuid, String);

/// Cached roles plus an eviction epoch per organization and per member. A hub read
/// that started before an eviction must not write its answer back afterwards.
#[derive(Default)]
struct MemberCache {
    roles: HashMap<MemberKey, (OrganizationRole, i64)>,
    member_epochs: HashMap<MemberKey, u64>,
    organization_epochs: HashMap<Uuid, u64>,
}
impl MemberCache {
    fn epoch(&self, key: &MemberKey) -> (u64, u64) {
        (
            self.organization_epochs
                .get(&key.0)
                .copied()
                .unwrap_or_default(),
            self.member_epochs.get(key).copied().unwrap_or_default(),
        )
    }
}

/// Organization grants and memberships for `HubAccountPlan`, cached for
/// `ORGANIZATION_CACHE_TTL_SECONDS`.
pub(crate) struct HubOrganizationPlans<G, C, K> {
    product_id: String,
    grants: Arc<G>,
    cache: Arc<C>,
    clock: Arc<K>,
    members: Mutex<MemberCache>,
    trace: MembershipTrace,
}

/// What `hub_member` read: the role, and the hub's trace clock when it answered.
struct HubAnswer {
    role: Option<OrganizationRole>,
    trace_clock: Option<u64>,
}
impl<G: OrganizationGrants, C: EntitlementCache, K: Clock> HubOrganizationPlans<G, C, K> {
    pub(crate) fn new(product_id: String, grants: Arc<G>, cache: Arc<C>, clock: Arc<K>) -> Self {
        Self {
            product_id,
            grants,
            cache,
            clock,
            members: Mutex::default(),
            trace: MembershipTrace::disabled(),
        }
    }

    pub(crate) fn with_trace(mut self, trace: MembershipTrace) -> Self {
        self.trace = trace;
        self
    }

    pub(crate) fn with_clock<N: Clock>(self, clock: Arc<N>) -> HubOrganizationPlans<G, C, N> {
        HubOrganizationPlans {
            product_id: self.product_id,
            grants: self.grants,
            cache: self.cache,
            clock,
            members: self.members,
            trace: self.trace,
        }
    }

    fn now(&self) -> i64 {
        self.clock.now().as_second()
    }

    pub(crate) fn evict(&self, organization_id: Uuid, suite_subject: &str) {
        let key = (organization_id, suite_subject.to_owned());
        let mut members = self.lock_members();
        members.roles.remove(&key);
        let epoch = members.member_epochs.entry(key).or_default();
        *epoch = epoch.wrapping_add(1);
    }

    pub(crate) async fn evict_organization(
        &self,
        organization_id: Uuid,
        revision: u64,
    ) -> Result<(), PlanError> {
        {
            let mut members = self.lock_members();
            members
                .roles
                .retain(|(organization, _), _| *organization != organization_id);
            let epoch = members
                .organization_epochs
                .entry(organization_id)
                .or_default();
            *epoch = epoch.wrapping_add(1);
        }
        self.cache
            .require_revision(
                &organization_cache_subject(organization_id),
                &organization_cache_product(&self.product_id),
                revision,
            )
            .await
            .map_err(|_| PlanError::EntitlementsUnavailable)
    }

    pub(crate) async fn refresh(
        &self,
        organization_id: Uuid,
    ) -> Result<OrganizationEntitlement, PlanError> {
        for _ in 0..SUMMARY_ATTEMPTS {
            let (name, pulled) = self.pull(organization_id).await?;
            self.cache
                .store(&pulled)
                .await
                .map_err(|_| PlanError::EntitlementsUnavailable)?;
            let newest = self
                .cache
                .revision(&pulled.subject, &pulled.product_id)
                .await
                .map_err(|_| PlanError::EntitlementsUnavailable)?;
            if newest <= pulled.revision {
                return Ok(organization_entitlement(organization_id, name, pulled));
            }
        }
        Err(PlanError::EntitlementsUnavailable)
    }

    async fn pull(
        &self,
        organization_id: Uuid,
    ) -> Result<(Option<String>, EntitlementSnapshot), PlanError> {
        let summary = self
            .grants
            .summary(organization_id)
            .await
            .map_err(|error| match error {
                OrganizationError::NotFound => PlanError::OrganizationNotAccessible,
                OrganizationError::Unavailable | OrganizationError::Hub(_) => {
                    PlanError::EntitlementsUnavailable
                }
            })?;
        if summary.organization_id != organization_id || summary.product_id != self.product_id {
            return Err(PlanError::EntitlementsUnavailable);
        }
        let features = match summary.status {
            OrganizationStatus::Active => summary.features,
            OrganizationStatus::Suspended => Vec::new(),
        };
        let snapshot = EntitlementSnapshot {
            subject: organization_cache_subject(organization_id),
            product_id: organization_cache_product(&self.product_id),
            tier: summary.tier,
            features,
            revision: summary.revision,
            valid_until: self.now().saturating_add(ORGANIZATION_CACHE_TTL_SECONDS),
            grace_until: None,
        };
        Ok((summary.name, snapshot))
    }

    pub(crate) async fn current(
        &self,
        organization_id: Uuid,
    ) -> Result<OrganizationEntitlement, PlanError> {
        let cached = self
            .cache
            .get(
                &organization_cache_subject(organization_id),
                &organization_cache_product(&self.product_id),
                self.now(),
            )
            .await
            .map_err(|_| PlanError::EntitlementsUnavailable)?;
        match cached {
            Some(snapshot) => Ok(organization_entitlement(organization_id, None, snapshot)),
            None => self.refresh(organization_id).await,
        }
    }

    pub(crate) async fn membership(
        &self,
        organization_id: Uuid,
        suite_subject: &str,
    ) -> Result<Option<OrganizationRole>, PlanError> {
        let key = (organization_id, suite_subject.to_owned());
        if let Some(role) = self.cached_member(&key) {
            self.trace
                .cached(organization_id, suite_subject, role)
                .await;
            return Ok(Some(role));
        }
        let started = self.lock_members().epoch(&key);
        let answer = self.hub_member(organization_id, suite_subject).await?;
        self.trace
            .read_started(
                organization_id,
                suite_subject,
                answer.role,
                answer.trace_clock,
            )
            .await;
        let stored = answer.role.and_then(|role| self.store(key, started, role));
        self.trace
            .read_finished(organization_id, suite_subject, stored)
            .await;
        Ok(stored)
    }

    /// Caches a role the hub confirmed, unless an eviction ran since the read
    /// started. Returns the role when it was stored.
    fn store(
        &self,
        key: MemberKey,
        started: (u64, u64),
        role: OrganizationRole,
    ) -> Option<OrganizationRole> {
        let until = self.now().saturating_add(ORGANIZATION_CACHE_TTL_SECONDS);
        let mut members = self.lock_members();
        if members.epoch(&key) != started {
            return None;
        }
        members.roles.insert(key, (role, until));
        Some(role)
    }

    fn lock_members(&self) -> std::sync::MutexGuard<'_, MemberCache> {
        self.members
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn cached_member(&self, key: &MemberKey) -> Option<OrganizationRole> {
        let now = self.now();
        let mut members = self.lock_members();
        members.roles.retain(|_, (_, until)| now < *until);
        members.roles.get(key).map(|(role, _)| *role)
    }

    async fn hub_member(
        &self,
        organization_id: Uuid,
        suite_subject: &str,
    ) -> Result<HubAnswer, PlanError> {
        let mut seen = HashSet::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_MEMBERSHIP_PAGES {
            let (page, trace_clock) = self
                .grants
                .subject_organizations_traced(suite_subject, cursor.as_deref())
                .await
                .map_err(|_| PlanError::EntitlementsUnavailable)?;
            if let Some(item) = page
                .items
                .iter()
                .find(|item| item.organization_id == organization_id)
            {
                return Ok(HubAnswer {
                    role: Some(item.account_role),
                    trace_clock,
                });
            }
            let Some(next) = page.next_cursor else {
                return Ok(HubAnswer {
                    role: None,
                    trace_clock,
                });
            };
            if !seen.insert(next.clone()) {
                return Err(PlanError::EntitlementsUnavailable);
            }
            cursor = Some(next);
        }
        Err(PlanError::EntitlementsUnavailable)
    }
}

pub(crate) fn organization_entitlement(
    organization_id: Uuid,
    name: Option<String>,
    snapshot: EntitlementSnapshot,
) -> OrganizationEntitlement {
    OrganizationEntitlement {
        organization: EntitlementOrganization {
            organization_id,
            name,
        },
        tier: snapshot.tier,
        features: snapshot.features,
        revision: snapshot.revision,
    }
}

/// Evicts cached memberships and organization grants when the hub reports a
/// change, then passes every event to `next`. Without it a removed member keeps
/// access until `ORGANIZATION_CACHE_TTL_SECONDS` pass.
pub struct MembershipEvictionHandler<P, N> {
    plan: Arc<P>,
    next: Arc<N>,
    trace: MembershipTrace,
}
impl<P: AccountPlan, N: PlatformEventHandler> MembershipEvictionHandler<P, N> {
    pub fn new(plan: Arc<P>, next: Arc<N>) -> Self {
        Self {
            plan,
            next,
            trace: MembershipTrace::disabled(),
        }
    }

    /// Logs `DeliverEvent` after a member eviction. Pass the trace given to
    /// `HubAccountPlan::with_membership_trace`.
    #[must_use]
    pub fn with_trace(mut self, trace: MembershipTrace) -> Self {
        self.trace = trace;
        self
    }

    async fn evict_member(&self, event: &PlatformEvent, organization_id: Uuid, subject: &str) {
        self.plan.evict_member(organization_id, subject).await;
        self.trace
            .delivered(
                &event.envelope().event_id,
                organization_id,
                subject,
                event.trace_clock(),
            )
            .await;
    }

    async fn evict(&self, event: &PlatformEvent) -> Result<(), PlatformError> {
        match event.kind() {
            PlatformEventKind::OrganizationMembershipChanged(changed) => {
                self.evict_member(event, changed.organization_id, &changed.suite_subject)
                    .await;
            }
            PlatformEventKind::SeatChanged(changed) => {
                self.evict_member(event, changed.organization_id, &changed.suite_subject)
                    .await;
            }
            PlatformEventKind::OrganizationUpdated(changed) => {
                self.plan
                    .evict_organization(changed.organization_id, changed.revision)
                    .await
                    .map_err(|_| PlatformError::Unavailable)?;
            }
            _ => {}
        }
        Ok(())
    }
}
impl<P: AccountPlan, N: PlatformEventHandler> PlatformEventHandler
    for MembershipEvictionHandler<P, N>
{
    type Prepared = N::Prepared;
    async fn prepare(&self, event: &PlatformEvent) -> Result<Option<N::Prepared>, PlatformError> {
        self.prepare_at(event, SystemClock.now()).await
    }
    async fn prepare_at(
        &self,
        event: &PlatformEvent,
        now: jiff::Timestamp,
    ) -> Result<Option<N::Prepared>, PlatformError> {
        self.evict(event).await?;
        self.next.prepare_at(event, now).await
    }
    async fn handle(
        &self,
        event: &PlatformEvent,
        context: &mut EventContext<'_>,
    ) -> Result<(), PlatformError> {
        self.evict(event).await?;
        self.next.handle(event, context).await
    }
}

#[cfg(test)]
#[path = "plan_organization_tests.rs"]
mod tests;
