use std::{collections::BTreeMap, time::Duration};

use baukit_core::clock::Timestamp;
use baukit_runtime::answer_limit::answered;
use baukit_runtime::{LoopSpec, LoopSpecError, ShutdownToken, supervised_loop};
use baukit_trace::protocol_event;

use super::{
    DeleteOutcome, KeyChange, KeyChangeKind, KeyChangeLog, KeyRingStep, KeyRingStore, KeyState,
    ManagedKeyError, ManagedKeys, PassTime, RESEAL_BATCH_SIZE, RingKeys, RingState,
    RotationSchedule, SealedRows, StoredKey, metrics,
};

const MODEL: &str = "KeyRotation";
const LOOP: &str = "rotation";
const FIRST_VERSION: i32 = 1;
/// Bounds one pass, so that it ends and the loop reports its heartbeat. The next pass goes on.
const MAX_BATCHES_PER_PASS: usize = 100;
/// How long one call of a [`SealedRows`] or a [`KeyChangeLog`] may take. Each runs a few statements,
/// and PostgreSQL ends every one of them after 30 seconds.
const HOOK_LIMIT: Duration = Duration::from_mins(2);

/// What one [`KeyRotation::pass`] did.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PassReport {
    /// Every change of a key, in order. The [`KeyChangeLog`] has recorded each of them.
    pub changes: Vec<KeyChange>,
    /// Rows that the active key seals now.
    pub resealed: u64,
    /// Rows that their key did not open.
    pub unopenable_rows: u64,
}

/// Creates, activates, reseals and deletes the keys of one ring.
///
/// Every instance of a service runs it. Each step is a transaction of its own that starts with the
/// lock on the ring and decides from what it then reads, so a crash needs no cleanup.
///
/// A step also ends when the database stops answering, so neither a pass nor [`KeyRotation::start`]
/// hangs on a dead connection. Each call of `rows` and `log` has 2 minutes.
pub struct KeyRotation<S, R, L> {
    keys: ManagedKeys<S>,
    rows: R,
    log: L,
    schedule: RotationSchedule,
    hook_limit: Duration,
}

/// The next change of a ring's keys.
enum Change {
    Create,
    Rewrap(Vec<i32>),
    Activate { version: i32, replaces: i32 },
    Prepare { version: i32 },
}

impl<S, R, L> KeyRotation<S, R, L>
where
    S: KeyRingStore,
    R: SealedRows<S::Step>,
    L: KeyChangeLog<S::Step>,
{
    /// Composes a rotation.
    ///
    /// # Errors
    ///
    /// [`ManagedKeyError::Schedule`] when [`RotationSchedule::validate`] rejects `schedule`.
    pub fn new(
        keys: ManagedKeys<S>,
        rows: R,
        log: L,
        schedule: RotationSchedule,
    ) -> Result<Self, ManagedKeyError> {
        schedule.validate()?;
        Ok(Self {
            keys,
            rows,
            log,
            schedule,
            hook_limit: HOOK_LIMIT,
        })
    }

    #[cfg(test)]
    pub(super) const fn with_hook_limit(mut self, limit: Duration) -> Self {
        self.hook_limit = limit;
        self
    }

    /// Creates the first key of an empty ring and fills the cache. Call it once at startup, before
    /// the service seals anything. Instances that start together agree on one key.
    ///
    /// # Errors
    ///
    /// The errors of [`ManagedKeys::active_keys`] and of the [`KeyChangeLog`].
    pub async fn start(&self, time: PassTime) -> Result<(), ManagedKeyError> {
        let mut step = self.begin(time).await?;
        let state = step.ring().await?;
        if state.keys.is_empty() {
            self.apply(step, &state, None, &Change::Create).await?;
        } else {
            drop(step);
        }
        self.keys.refresh().await?;
        self.keys.active_keys().await.map(drop)
    }

    /// Takes every step that is due at `time`.
    ///
    /// # Errors
    ///
    /// [`ManagedKeyError::UnopenableKey`] when no root key opens one of the keys. The pass then
    /// changes nothing, and in particular makes no new key. Otherwise the errors of the store and
    /// of the two ports. Steps that committed before the error stay.
    pub async fn pass(&self, time: PassTime) -> Result<PassReport, ManagedKeyError> {
        let mut report = PassReport::default();
        while self.change_keys(time, &mut report).await? {}
        self.reseal_rows(time, &mut report).await?;
        while self.delete_key(time, &mut report).await? {}
        Ok(report)
    }

    /// Runs [`KeyRotation::pass`] on every refresh interval until `shutdown`. `name` labels the
    /// heartbeat, so each ring of a process needs its own.
    ///
    /// # Errors
    ///
    /// [`LoopSpecError`] when `name` cannot label a metric.
    pub async fn run(
        &self,
        name: &'static str,
        shutdown: &ShutdownToken,
    ) -> Result<(), LoopSpecError> {
        let spec = LoopSpec::new(name, self.schedule.refresh_interval)?;
        supervised_loop(spec, shutdown, || async {
            self.pass(PassTime::StoreClock).await.map(drop)
        })
        .await;
        Ok(())
    }

    /// Runs [`ManagedKeys::refresh`] on every refresh interval until `shutdown`. It is a loop of its
    /// own, because a pass that reseals many rows takes longer than the interval.
    ///
    /// # Errors
    ///
    /// [`LoopSpecError`] when `name` cannot label a metric.
    pub async fn run_refresh(
        &self,
        name: &'static str,
        shutdown: &ShutdownToken,
    ) -> Result<(), LoopSpecError> {
        let spec = LoopSpec::new(name, self.schedule.refresh_interval)?;
        supervised_loop(spec, shutdown, || async {
            self.keys.refresh().await.map(drop)
        })
        .await;
        Ok(())
    }

    async fn begin(&self, time: PassTime) -> Result<S::Step, ManagedKeyError> {
        self.keys.store().begin(self.keys.ring(), time).await
    }

    /// Opens the keys a step read. A key that no root key opens stops the pass.
    fn open(&self, state: &RingState) -> Result<Option<RingKeys>, ManagedKeyError> {
        let keys = RingKeys::open(self.keys.ring(), &state.keys, self.keys.root(), None)?;
        if let Some(keys) = &keys {
            keys.require_all()?;
        }
        Ok(keys)
    }

    /// Makes one change that is due and returns whether there was one.
    async fn change_keys(
        &self,
        time: PassTime,
        report: &mut PassReport,
    ) -> Result<bool, ManagedKeyError> {
        let mut step = self.begin(time).await?;
        let state = step.ring().await?;
        self.observe(&state, None);
        let keys = self.open(&state)?;
        let Some(change) = self.next_change(&state, keys.as_ref())? else {
            return Ok(false);
        };
        let changes = self.apply(step, &state, keys.as_ref(), &change).await?;
        report.changes.extend(changes);
        Ok(true)
    }

    fn next_change(
        &self,
        state: &RingState,
        keys: Option<&RingKeys>,
    ) -> Result<Option<Change>, ManagedKeyError> {
        let (Some(keys), Some(newest)) = (keys, state.keys.last()) else {
            return Ok(Some(Change::Create));
        };
        if !keys.outdated_wraps().is_empty() {
            return Ok(Some(Change::Rewrap(keys.outdated_wraps().to_vec())));
        }
        let prepared = in_state(state, KeyState::Prepared).next();
        if let Some(key) = prepared {
            let waited = age(key, state.now) >= self.schedule.activation_wait;
            return Ok(waited.then_some(Change::Activate {
                version: key.version,
                replaces: keys.active_version(),
            }));
        }
        let due = in_state(state, KeyState::Active)
            .filter_map(|key| self.rotation_delay(key, state.now))
            .next()
            .is_some();
        if !state.rotation_requested && !due {
            return Ok(None);
        }
        let version = newest
            .version
            .checked_add(1)
            .ok_or_else(|| ManagedKeyError::VersionsExhausted(self.keys.ring().to_string()))?;
        Ok(Some(Change::Prepare { version }))
    }

    async fn apply(
        &self,
        mut step: S::Step,
        state: &RingState,
        keys: Option<&RingKeys>,
        change: &Change,
    ) -> Result<Vec<KeyChange>, ManagedKeyError> {
        let at = state.now;
        let mut changed = Vec::new();
        match change {
            Change::Create => {
                self.insert(&mut step, FIRST_VERSION, KeyState::Active, at)
                    .await?;
                changed.push((FIRST_VERSION, KeyChangeKind::Created));
            }
            Change::Prepare { version } => {
                self.insert(&mut step, *version, KeyState::Prepared, at)
                    .await?;
                changed.push((*version, KeyChangeKind::Prepared));
            }
            Change::Activate { version, replaces } => {
                step.activate(*version, at).await?;
                changed.push((*replaces, KeyChangeKind::Retired));
                changed.push((*version, KeyChangeKind::Activated));
            }
            Change::Rewrap(versions) => {
                for &version in versions {
                    let Some(key) = keys.and_then(|keys| keys.expose(version)) else {
                        continue;
                    };
                    let wrapped = self.keys.root().wrap(self.keys.ring(), version, key)?;
                    step.rewrap(version, &wrapped, at).await?;
                    changed.push((version, KeyChangeKind::Rewrapped));
                }
            }
        }
        let changes = self.commit(step, &changed, at).await?;
        match change {
            Change::Prepare { version } => {
                protocol_event!(MODEL, LOOP, "CommitPrepare", { key: *version });
            }
            Change::Activate { version, .. } => {
                protocol_event!(MODEL, LOOP, "CommitActivate", { key: *version });
            }
            Change::Create | Change::Rewrap(_) => {}
        }
        Ok(changes)
    }

    async fn insert(
        &self,
        step: &mut S::Step,
        version: i32,
        state: KeyState,
        at: Timestamp,
    ) -> Result<(), ManagedKeyError> {
        let wrapped = self.keys.root().new_data_key(self.keys.ring(), version)?;
        step.insert_key(&StoredKey {
            version,
            state,
            wrapped,
            state_changed_at: at,
        })
        .await
    }

    /// Records the changes in the transaction that made them, commits it and reports them.
    async fn commit(
        &self,
        mut step: S::Step,
        changed: &[(i32, KeyChangeKind)],
        at: Timestamp,
    ) -> Result<Vec<KeyChange>, ManagedKeyError> {
        let ring = self.keys.ring();
        let changes: Vec<KeyChange> = changed
            .iter()
            .map(|&(version, kind)| KeyChange {
                ring: ring.clone(),
                version,
                kind,
                at,
            })
            .collect();
        let mut unrecorded = changes.iter().peekable();
        while let Some(change) = unrecorded.next() {
            answered(self.hook_limit, self.log.record(&mut step, change)).await?;
            if unrecorded.peek().is_some() {
                step.require_open("KeyChangeLog::record").await?;
            }
        }
        step.commit().await?;
        for KeyChange { version, kind, .. } in &changes {
            metrics::changed(ring, *kind);
            tracing::info!(%ring, version, change = kind.as_str(), "data key changed");
        }
        Ok(changes)
    }

    /// Seals the rows of older keys again, one batch per transaction.
    async fn reseal_rows(
        &self,
        time: PassTime,
        report: &mut PassReport,
    ) -> Result<(), ManagedKeyError> {
        let mut after = None;
        for _ in 0..MAX_BATCHES_PER_PASS {
            let mut step = self.begin(time).await?;
            let state = step.ring().await?;
            let Some(keys) = self.open(&state)? else {
                break;
            };
            if in_state(&state, KeyState::Retiring).next().is_none() {
                break;
            }
            let batch = self
                .rows
                .reseal(&mut step, &keys, after.as_ref(), RESEAL_BATCH_SIZE);
            let batch = answered(self.hook_limit, batch).await?;
            step.commit().await?;
            if batch.resealed > 0 {
                protocol_event!(MODEL, LOOP, "CommitReseal", { rows: batch.resealed });
            }
            report.resealed = report.resealed.saturating_add(batch.resealed);
            report.unopenable_rows = report.unopenable_rows.saturating_add(batch.unopenable);
            after = batch.next;
            if after.is_none() {
                break;
            }
        }
        if report.unopenable_rows > 0 {
            tracing::error!(
                ring = %self.keys.ring(),
                rows = report.unopenable_rows,
                "rows do not open and keep their old data key alive"
            );
        }
        metrics::unopenable_rows(self.keys.ring(), report.unopenable_rows);
        Ok(())
    }

    /// Deletes one key that has waited and that no row uses. Returns whether it did.
    async fn delete_key(
        &self,
        time: PassTime,
        report: &mut PassReport,
    ) -> Result<bool, ManagedKeyError> {
        let mut step = self.begin(time).await?;
        let state = step.ring().await?;
        let mut rows: BTreeMap<i32, u64> = state.keys.iter().map(|key| (key.version, 0)).collect();
        rows.extend(answered(self.hook_limit, self.rows.count_by_version(&mut step)).await?);
        step.require_open("SealedRows::count_by_version").await?;
        metrics::rows(self.keys.ring(), &rows);
        self.observe(&state, Some(&rows));
        let unused = in_state(&state, KeyState::Retiring).find(|key| {
            age(key, state.now) >= self.schedule.retirement && rows.get(&key.version) == Some(&0)
        });
        let Some(key) = unused else {
            return Ok(false);
        };
        let deleted = step.delete_key(key.version).await? == DeleteOutcome::Deleted;
        if deleted {
            let change = [(key.version, KeyChangeKind::Deleted)];
            report
                .changes
                .extend(self.commit(step, &change, state.now).await?);
        }
        protocol_event!(MODEL, LOOP, "CommitDelete", { key: key.version, deleted: deleted });
        Ok(deleted)
    }

    /// How long the active key is past its age, or `None` while it is not.
    fn rotation_delay(&self, active: &StoredKey, now: Timestamp) -> Option<Duration> {
        age(active, now).checked_sub(self.schedule.rotate_after?)
    }

    /// Exports ages and delay. Without `rows`, a ring that cannot reseal shows no delayed deletion.
    fn observe(&self, state: &RingState, rows: Option<&BTreeMap<i32, u64>>) {
        let ring = self.keys.ring();
        metrics::root_key_age(ring, elapsed(state.root_key_since, state.now));
        if self.schedule.rotate_after.is_some()
            && let Some(active) = in_state(state, KeyState::Active).next()
        {
            metrics::age(ring, age(active, state.now));
        }
        let unused = |key: &StoredKey| rows.is_some_and(|rows| rows.get(&key.version) == Some(&0));
        let overdue = state
            .keys
            .iter()
            .filter_map(|key| match key.state {
                KeyState::Prepared => {
                    age(key, state.now).checked_sub(self.schedule.activation_wait)
                }
                KeyState::Active => self.rotation_delay(key, state.now),
                KeyState::Retiring if R::RESEALS || unused(key) => {
                    age(key, state.now).checked_sub(self.schedule.retirement)
                }
                KeyState::Retiring => None,
            })
            .max()
            .unwrap_or_default();
        metrics::overdue(ring, overdue);
    }
}

fn in_state(state: &RingState, wanted: KeyState) -> impl Iterator<Item = &StoredKey> {
    state.keys.iter().filter(move |key| key.state == wanted)
}

/// How long a key has been in its state.
fn age(key: &StoredKey, now: Timestamp) -> Duration {
    elapsed(key.state_changed_at, now)
}

/// The time since `since`, zero when the clock went back.
fn elapsed(since: Timestamp, now: Timestamp) -> Duration {
    Duration::try_from(now.duration_since(since)).unwrap_or_default()
}
