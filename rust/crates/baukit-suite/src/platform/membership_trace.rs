//! MembershipCache trace events (`models/MembershipCache`).
//!
//! [`MembershipTrace`] is a replica's side: `HubAccountPlan` logs
//! `CachedRequest`, `StartRead` and `FinishRead`, and
//! `MembershipEvictionHandler` logs `DeliverEvent`. [`MembershipHubTrace`] is
//! the hub's side, `Remove` and `ChangeRole`, for a hub stand-in in tests and
//! fixtures. Without the `trace-validation` feature both hold nothing and every
//! method is a no-op.
//!
//! The hub orders the protocol, the way PostgreSQL orders JobLease. It keeps a
//! Lamport clock, ticks it for every change and every membership answer, and
//! writes a change at `seq = 2 * clock`. The clock travels to the replica in the
//! read answer (`OrganizationGrants::subject_organizations_traced`) and in the delivery's
//! `tracestate` (`baukit=lc:<n>`), and the replica keeps the highest one it saw.
//! A replica line takes `seq = 2 * seen + 1`, so it sorts after every hub change
//! the replica saw and before the next one. `StartRead` takes the answer's own
//! clock: the model reads the hub at the moment the hub answered.
//!
//! Every line carries `args.member`, the organization id and the hex-encoded
//! suite subject, which `MembershipCacheTrace.project` splits on.

use std::path::Path;

use uuid::Uuid;

use super::OrganizationRole;

/// The trace could not be set up or lost a line.
#[derive(Debug, thiserror::Error)]
pub enum MembershipTraceError {
    /// A process name that is not ASCII letters, digits, `_` and `-`.
    #[error("invalid trace process name {0:?}")]
    Name(String),
    /// Writing a line failed; later lines were dropped.
    #[error("membership trace write failed: {0}")]
    Write(String),
}

/// A replica's MembershipCache trace. Pass the same value to
/// `HubAccountPlan::with_membership_trace` and
/// `MembershipEvictionHandler::with_trace`, so both see the same hub clock.
#[derive(Clone, Debug, Default)]
pub struct MembershipTrace(imp::Replica);

impl MembershipTrace {
    /// A trace that writes nothing.
    #[must_use]
    pub fn disabled() -> Self {
        Self::default()
    }

    /// With the `trace-validation` feature and `BAUKIT_TRACE_DIR` set, writes
    /// `<dir>/MembershipCache/<process>-0.ndjson` with `replica` as the model
    /// replica (`r1` or `r2` in `MembershipCacheTrace.cfg`). Otherwise writes
    /// nothing.
    ///
    /// # Errors
    /// [`MembershipTraceError::Name`] when the feature is on and `process` is
    /// not ASCII letters, digits, `_` and `-`.
    pub fn from_env(process: &str, replica: &str) -> Result<Self, MembershipTraceError> {
        imp::Replica::new(imp::env_dir().as_deref(), process, replica).map(Self)
    }

    /// As [`Self::from_env`], under `dir` instead of `BAUKIT_TRACE_DIR`.
    ///
    /// # Errors
    /// As [`Self::from_env`].
    pub fn in_dir(dir: &Path, process: &str, replica: &str) -> Result<Self, MembershipTraceError> {
        imp::Replica::new(Some(dir.as_os_str()), process, replica).map(Self)
    }

    /// The first write error since the trace was created.
    ///
    /// # Errors
    /// [`MembershipTraceError::Write`] when a line was lost.
    pub async fn finish(&self) -> Result<(), MembershipTraceError> {
        self.0.finish().await
    }

    pub(crate) async fn cached(
        &self,
        organization_id: Uuid,
        subject: &str,
        role: OrganizationRole,
    ) {
        protocol::cached(role);
        self.0.cached(organization_id, subject, role).await;
    }

    pub(crate) async fn read_started(
        &self,
        organization_id: Uuid,
        subject: &str,
        answer: Option<OrganizationRole>,
        hub_clock: Option<u64>,
    ) {
        protocol::read_started(answer);
        self.0
            .read_started(organization_id, subject, answer, hub_clock)
            .await;
    }

    pub(crate) async fn read_finished(
        &self,
        organization_id: Uuid,
        subject: &str,
        stored: Option<OrganizationRole>,
    ) {
        protocol::read_finished(stored);
        self.0.read_finished(organization_id, subject, stored).await;
    }

    pub(crate) async fn delivered(
        &self,
        event_id: &str,
        organization_id: Uuid,
        subject: &str,
        hub_clock: Option<u64>,
    ) {
        protocol::delivered();
        self.0
            .delivered(event_id, organization_id, subject, hub_clock)
            .await;
    }
}

/// The hub's MembershipCache trace, for a hub stand-in that changes
/// memberships and answers membership reads.
#[derive(Clone, Debug, Default)]
pub struct MembershipHubTrace(imp::Hub);

impl MembershipHubTrace {
    /// A trace that writes nothing.
    #[must_use]
    pub fn disabled() -> Self {
        Self::default()
    }

    /// With the `trace-validation` feature, writes
    /// `<dir>/MembershipCache/<process>-0.ndjson`. Otherwise writes nothing.
    ///
    /// # Errors
    /// [`MembershipTraceError::Name`] when the feature is on and `process` is
    /// not ASCII letters, digits, `_` and `-`.
    pub fn in_dir(dir: &Path, process: &str) -> Result<Self, MembershipTraceError> {
        imp::Hub::new(Some(dir.as_os_str()), process).map(Self)
    }

    /// As [`Self::in_dir`], under `BAUKIT_TRACE_DIR` when it is set.
    ///
    /// # Errors
    /// As [`Self::in_dir`].
    pub fn from_env(process: &str) -> Result<Self, MembershipTraceError> {
        imp::Hub::new(imp::env_dir().as_deref(), process).map(Self)
    }

    /// The hub answers a membership read: the clock to return in
    /// `OrganizationGrants::subject_organizations_traced`. `None` without the feature.
    pub fn answered(&self) -> Option<u64> {
        self.0.tick()
    }

    /// The member was removed: logs `Remove` and returns the clock for the
    /// delivery's `tracestate`.
    pub async fn removed(&self, organization_id: Uuid, subject: &str) -> Option<u64> {
        protocol::changed("Remove");
        self.0.change("Remove", organization_id, subject).await
    }

    /// The member's role changed from Member to Billing: logs `ChangeRole` and
    /// returns the clock for the delivery's `tracestate`.
    pub async fn role_changed(&self, organization_id: Uuid, subject: &str) -> Option<u64> {
        protocol::changed("ChangeRole");
        self.0.change("ChangeRole", organization_id, subject).await
    }

    /// The first write error since the trace was created.
    ///
    /// # Errors
    /// [`MembershipTraceError::Write`] when a line was lost.
    pub async fn finish(&self) -> Result<(), MembershipTraceError> {
        self.0.finish().await
    }
}

/// One `baukit.protocol` span event per step, in every build. Nodes are roles
/// and fields are model states, never organization ids or subjects.
mod protocol {
    use baukit_trace::protocol_event;

    use super::OrganizationRole;

    const MODEL: &str = "MembershipCache";
    const REPLICA: &str = "replica";
    const HUB: &str = "hub";

    /// The model has two roles. Owner and Admin pass `require_role(Member)`
    /// like Member does, so they map to `member`; Billing does not.
    pub(super) fn model_role(role: OrganizationRole) -> &'static str {
        if role.satisfies(OrganizationRole::Member) {
            "member"
        } else {
            "billing"
        }
    }

    pub(super) fn model_answer(role: Option<OrganizationRole>) -> &'static str {
        role.map_or("none", model_role)
    }

    pub(super) fn cached(role: OrganizationRole) {
        protocol_event!(MODEL, REPLICA, "CachedRequest", { role: model_role(role) });
    }

    pub(super) fn read_started(answer: Option<OrganizationRole>) {
        protocol_event!(MODEL, REPLICA, "StartRead", {
            member: answer.is_some(),
            role: model_answer(answer),
        });
    }

    pub(super) fn read_finished(stored: Option<OrganizationRole>) {
        protocol_event!(MODEL, REPLICA, "FinishRead", { role: model_answer(stored) });
    }

    pub(super) fn delivered() {
        protocol_event!(MODEL, REPLICA, "DeliverEvent");
    }

    pub(super) fn changed(event: &'static str) {
        protocol_event!(MODEL, HUB, event);
    }
}

#[cfg(not(feature = "trace-validation"))]
mod imp {
    use std::{
        ffi::{OsStr, OsString},
        future::{Future, ready},
    };

    use uuid::Uuid;

    use super::{MembershipTraceError, OrganizationRole};

    pub(super) const fn env_dir() -> Option<OsString> {
        None
    }

    #[derive(Clone, Debug, Default)]
    pub(super) struct Replica;

    impl Replica {
        pub(super) const fn new(
            _dir: Option<&OsStr>,
            _process: &str,
            _replica: &str,
        ) -> Result<Self, MembershipTraceError> {
            Ok(Self)
        }
        pub(super) fn finish(
            &self,
        ) -> impl Future<Output = Result<(), MembershipTraceError>> + Send {
            ready(Ok(()))
        }
        pub(super) fn cached(
            &self,
            _: Uuid,
            _: &str,
            _: OrganizationRole,
        ) -> impl Future<Output = ()> + Send {
            ready(())
        }
        pub(super) fn read_started(
            &self,
            _: Uuid,
            _: &str,
            _: Option<OrganizationRole>,
            _: Option<u64>,
        ) -> impl Future<Output = ()> + Send {
            ready(())
        }
        pub(super) fn read_finished(
            &self,
            _: Uuid,
            _: &str,
            _: Option<OrganizationRole>,
        ) -> impl Future<Output = ()> + Send {
            ready(())
        }
        pub(super) fn delivered(
            &self,
            _: &str,
            _: Uuid,
            _: &str,
            _: Option<u64>,
        ) -> impl Future<Output = ()> + Send {
            ready(())
        }
    }

    #[derive(Clone, Debug, Default)]
    pub(super) struct Hub;

    impl Hub {
        pub(super) const fn new(
            _dir: Option<&OsStr>,
            _process: &str,
        ) -> Result<Self, MembershipTraceError> {
            Ok(Self)
        }
        pub(super) const fn tick(&self) -> Option<u64> {
            None
        }
        pub(super) fn change(
            &self,
            _: &'static str,
            _: Uuid,
            _: &str,
        ) -> impl Future<Output = Option<u64>> + Send {
            ready(None)
        }
        pub(super) fn finish(
            &self,
        ) -> impl Future<Output = Result<(), MembershipTraceError>> + Send {
            ready(Ok(()))
        }
    }
}

#[cfg(feature = "trace-validation")]
mod imp {
    use std::{
        collections::HashSet,
        ffi::{OsStr, OsString},
        sync::{Arc, Mutex, MutexGuard, PoisonError},
    };

    use baukit_trace::{
        LamportClock, SelectedTraceSink, TRACE_DIR_ENV, TraceRecord, TraceRun, TraceSink as _,
        report_lost_events,
    };
    use uuid::Uuid;

    use super::{
        MembershipTraceError, OrganizationRole,
        protocol::{model_answer, model_role},
    };

    const MODEL: &str = "MembershipCache";
    const HUB_NODE: &str = "hub";

    pub(super) fn env_dir() -> Option<OsString> {
        std::env::var_os(TRACE_DIR_ENV)
    }

    fn sink(dir: Option<&OsStr>, process: &str) -> Result<SelectedTraceSink, MembershipTraceError> {
        let run = TraceRun::new(process, 0)
            .map_err(|_| MembershipTraceError::Name(process.to_owned()))?;
        Ok(SelectedTraceSink::from_dir(dir, run))
    }

    async fn finish(sink: &SelectedTraceSink) -> Result<(), MembershipTraceError> {
        sink.finish()
            .await
            .map_err(|error| MembershipTraceError::Write(error.to_string()))
    }

    /// The `args.member` value: one model instance per organization and subject.
    pub(super) fn member_key(organization_id: Uuid, subject: &str) -> String {
        let mut key = organization_id.to_string();
        key.push('-');
        for byte in subject.bytes() {
            key.extend(char::from_digit(u32::from(byte >> 4), 16));
            key.extend(char::from_digit(u32::from(byte & 0x0f), 16));
        }
        key
    }

    /// A panic of another holder leaves these states usable: each change is one assignment or insert.
    fn locked<T>(state: &Mutex<T>) -> MutexGuard<'_, T> {
        state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn hub_seq(clock: u64) -> u64 {
        clock.saturating_mul(2)
    }

    fn replica_seq(seen: u64) -> u64 {
        hub_seq(seen).saturating_add(1)
    }

    #[derive(Clone, Debug, Default)]
    pub(super) struct Replica(Option<Arc<ReplicaInner>>);

    #[derive(Debug)]
    struct ReplicaInner {
        sink: SelectedTraceSink,
        replica: String,
        state: Mutex<ReplicaState>,
    }

    #[derive(Debug, Default)]
    struct ReplicaState {
        /// The highest hub clock this replica saw.
        seen: u64,
        /// Events already logged; an inbox may evict twice for one event.
        delivered: HashSet<String>,
    }

    impl ReplicaInner {
        /// Raises the seen hub clock and returns the `seq` of a local line.
        fn observe(&self, hub_clock: Option<u64>) -> u64 {
            let mut state = locked(&self.state);
            state.seen = state.seen.max(hub_clock.unwrap_or_default());
            replica_seq(state.seen)
        }

        fn first_delivery(&self, event_id: &str) -> bool {
            locked(&self.state).delivered.insert(event_id.to_owned())
        }
    }

    impl Replica {
        pub(super) fn new(
            dir: Option<&OsStr>,
            process: &str,
            replica: &str,
        ) -> Result<Self, MembershipTraceError> {
            Ok(Self(Some(Arc::new(ReplicaInner {
                sink: sink(dir, process)?,
                replica: replica.to_owned(),
                state: Mutex::default(),
            }))))
        }

        pub(super) async fn finish(&self) -> Result<(), MembershipTraceError> {
            match &self.0 {
                Some(inner) => finish(&inner.sink).await,
                None => Ok(()),
            }
        }

        pub(super) async fn cached(
            &self,
            organization_id: Uuid,
            subject: &str,
            role: OrganizationRole,
        ) {
            let Some(inner) = &self.0 else { return };
            let seq = inner.observe(None);
            let (replica, member) = (inner.replica.as_str(), member_key(organization_id, subject));
            let record = TraceRecord::new(MODEL, replica, "CachedRequest")
                .arg("member", member)
                .arg("replica", replica)
                .state("role", model_role(role));
            inner.sink.emit_with_seq(record, seq).await;
        }

        pub(super) async fn read_started(
            &self,
            organization_id: Uuid,
            subject: &str,
            answer: Option<OrganizationRole>,
            hub_clock: Option<u64>,
        ) {
            let Some(inner) = &self.0 else { return };
            let local = inner.observe(hub_clock);
            let seq = hub_clock.map_or(local, replica_seq);
            let (replica, member) = (inner.replica.as_str(), member_key(organization_id, subject));
            let record = TraceRecord::new(MODEL, replica, "StartRead")
                .arg("member", member)
                .arg("replica", replica)
                .state("member", answer.is_some());
            let record = match answer {
                Some(role) => record.state("role", model_role(role)),
                None => record,
            };
            inner.sink.emit_with_seq(record, seq).await;
        }

        pub(super) async fn read_finished(
            &self,
            organization_id: Uuid,
            subject: &str,
            stored: Option<OrganizationRole>,
        ) {
            let Some(inner) = &self.0 else { return };
            let seq = inner.observe(None);
            let (replica, member) = (inner.replica.as_str(), member_key(organization_id, subject));
            let record = TraceRecord::new(MODEL, replica, "FinishRead")
                .arg("member", member)
                .arg("replica", replica)
                .state("role", model_answer(stored));
            inner.sink.emit_with_seq(record, seq).await;
        }

        pub(super) async fn delivered(
            &self,
            event_id: &str,
            organization_id: Uuid,
            subject: &str,
            hub_clock: Option<u64>,
        ) {
            let Some(inner) = &self.0 else { return };
            if !inner.first_delivery(event_id) {
                return;
            }
            let seq = inner.observe(hub_clock);
            let (replica, member) = (inner.replica.as_str(), member_key(organization_id, subject));
            let record = TraceRecord::new(MODEL, replica, "DeliverEvent")
                .arg("member", member)
                .arg("replica", replica);
            inner.sink.emit_with_seq(record, seq).await;
        }
    }

    #[derive(Clone, Debug, Default)]
    pub(super) struct Hub(Option<Arc<HubInner>>);

    #[derive(Debug)]
    struct HubInner {
        sink: SelectedTraceSink,
        clock: Mutex<LamportClock>,
    }

    impl Hub {
        pub(super) fn new(
            dir: Option<&OsStr>,
            process: &str,
        ) -> Result<Self, MembershipTraceError> {
            Ok(Self(Some(Arc::new(HubInner {
                sink: sink(dir, process)?,
                clock: Mutex::default(),
            }))))
        }

        pub(super) fn tick(&self) -> Option<u64> {
            let inner = self.0.as_ref()?;
            let ticked = locked(&inner.clock).tick();
            ticked.inspect_err(|error| report_lost_events(error)).ok()
        }

        pub(super) async fn change(
            &self,
            event: &'static str,
            organization_id: Uuid,
            subject: &str,
        ) -> Option<u64> {
            let inner = self.0.as_ref()?;
            let clock = self.tick()?;
            let member = member_key(organization_id, subject);
            let record = TraceRecord::new(MODEL, HUB_NODE, event).arg("member", member);
            inner.sink.emit_with_seq(record, hub_seq(clock)).await;
            Some(clock)
        }

        pub(super) async fn finish(&self) -> Result<(), MembershipTraceError> {
            match &self.0 {
                Some(inner) => finish(&inner.sink).await,
                None => Ok(()),
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use uuid::Uuid;

        use super::{OrganizationRole, member_key, model_role, replica_seq};

        #[test]
        fn member_key_is_injective_and_file_safe() {
            let org = Uuid::from_u128(1);
            let pipe = member_key(org, "a|b");
            let dash = member_key(org, "a-b");
            assert_ne!(pipe, dash);
            assert_eq!(pipe, "00000000-0000-0000-0000-000000000001-617c62");
            assert!(pipe.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'));
        }

        #[test]
        fn roles_map_by_require_member() {
            assert_eq!(model_role(OrganizationRole::Owner), "member");
            assert_eq!(model_role(OrganizationRole::Admin), "member");
            assert_eq!(model_role(OrganizationRole::Member), "member");
            assert_eq!(model_role(OrganizationRole::Billing), "billing");
        }

        #[test]
        fn a_replica_line_sorts_between_hub_changes() {
            assert!(super::hub_seq(3) < replica_seq(3));
            assert!(replica_seq(3) < super::hub_seq(4));
            assert_eq!(replica_seq(u64::MAX), u64::MAX);
        }
    }
}

#[cfg(test)]
#[path = "membership_protocol_tests.rs"]
mod protocol_tests;
