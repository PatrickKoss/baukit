#![cfg(test)]
//! The protocol of `models/KeyRotation` on the in-memory store, with time as an argument.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use baukit_credential_vault::{
    CredentialSecrets, EncryptedCredentials,
    managed::{
        DATA_KEY_AGE_SECONDS, DATA_KEY_ROOT_KEY_AGE_SECONDS, DATA_KEY_ROTATION_OVERDUE_SECONDS,
        DATA_KEY_ROWS, DATA_KEY_STATE_CHANGES_TOTAL, DATA_KEY_UNOPENABLE_KEYS,
        DATA_KEY_UNOPENABLE_ROWS, KeyChangeKind, KeyRingStep as _, KeyRingStore as _, KeyRotation,
        KeyState, ManagedKeyError, ManagedKeys, MemoryKeyChangeLog, MemoryKeyRingStep,
        MemoryKeyRingStore, MemorySealedRows, PassTime, ResealBatch, RingKeys, RingName, RootKey,
        RotationRequest, RotationSchedule, RowWriteError, ScheduleError, SealedRows, StoredKey,
    },
};
use metrics_util::debugging::{DebugValue, DebuggingRecorder, Snapshotter};
use uuid::Uuid;

use crate::{rows, support};
use rows::{opened, read, replaced_root, seal};
use support::{DAY, HOUR, RING, at, ring, root};

const FIVE_MINUTES: i64 = 5 * 60;

type Rotation = KeyRotation<MemoryKeyRingStore, MemorySealedRows, MemoryKeyChangeLog>;

struct Instance {
    keys: ManagedKeys<MemoryKeyRingStore>,
    rotation: Rotation,
    rows: MemorySealedRows,
}

fn instance(store: &MemoryKeyRingStore, root: RootKey) -> Instance {
    let keys = ManagedKeys::new(store.clone(), ring(), root);
    let rows = store.rows(&ring());
    let rotation = KeyRotation::new(
        keys.clone(),
        rows.clone(),
        MemoryKeyChangeLog,
        RotationSchedule::default(),
    )
    .expect("the default schedule");
    Instance {
        keys,
        rotation,
        rows,
    }
}

impl Instance {
    async fn pass(&self, seconds: i64) -> Vec<(i32, KeyChangeKind)> {
        let report = self
            .rotation
            .pass(PassTime::At(at(seconds)))
            .await
            .expect("pass");
        kinds(&report.changes)
    }

    async fn store(&self, id: &str, value: &[u8]) {
        self.keys
            .store_row(async |keys| self.rows.put(id, seal(&keys, value)).await)
            .await
            .expect("store");
    }

    async fn read(&self, id: &str) -> Result<Vec<u8>, ManagedKeyError> {
        let value = read(&self.keys, async || Ok(self.rows.get(id))).await?;
        Ok(value.expect("a stored row"))
    }
}

fn kinds(changes: &[baukit_credential_vault::managed::KeyChange]) -> Vec<(i32, KeyChangeKind)> {
    changes
        .iter()
        .map(|change| (change.version, change.kind))
        .collect()
}

fn states(store: &MemoryKeyRingStore) -> Vec<(i32, KeyState)> {
    store
        .keys(&ring())
        .iter()
        .map(|key| (key.version, key.state))
        .collect()
}

async fn started(root_byte: u8) -> (MemoryKeyRingStore, Instance) {
    let store = MemoryKeyRingStore::new();
    let first = instance(&store, root(root_byte));
    first
        .rotation
        .start(PassTime::At(at(0)))
        .await
        .expect("start");
    (store, first)
}

#[tokio::test]
async fn instances_that_start_together_on_an_empty_ring_share_one_key() {
    let store = MemoryKeyRingStore::new();
    let (one, two) = (instance(&store, root(1)), instance(&store, root(1)));
    let time = PassTime::At(at(0));
    let (first, second) = tokio::join!(one.rotation.start(time), two.rotation.start(time));
    first.expect("first start");
    second.expect("second start");

    assert_eq!(states(&store), [(1, KeyState::Active)]);
    assert_eq!(kinds(&store.changes()), [(1, KeyChangeKind::Created)]);
    one.store("row", b"secret").await;
    assert_eq!(two.read("row").await.expect("open"), b"secret");
}

#[tokio::test]
async fn a_rotation_on_schedule_activates_after_the_wait_and_deletes_after_a_day() {
    let (store, one) = started(1).await;
    one.store("row", b"secret").await;

    assert_eq!(one.pass(90 * DAY - 1).await, []);
    let prepared_at = 90 * DAY;
    assert_eq!(one.pass(prepared_at).await, [(2, KeyChangeKind::Prepared)]);
    assert_eq!(one.pass(prepared_at + FIVE_MINUTES - 1).await, []);
    assert_eq!(one.rows.versions()["row"], 1);

    let active_at = prepared_at + FIVE_MINUTES;
    assert_eq!(
        one.pass(active_at).await,
        [(1, KeyChangeKind::Retired), (2, KeyChangeKind::Activated)]
    );
    assert_eq!(one.rows.versions()["row"], 2);
    assert_eq!(one.read("row").await.expect("open"), b"secret");

    assert_eq!(one.pass(active_at + DAY - 1).await, []);
    assert_eq!(
        one.pass(active_at + DAY).await,
        [(1, KeyChangeKind::Deleted)]
    );
    assert_eq!(states(&store), [(2, KeyState::Active)]);
}

#[tokio::test]
async fn the_log_holds_one_entry_for_each_change() {
    let (store, one) = started(1).await;
    one.keys.request_rotation().await.expect("request");
    one.pass(0).await;
    one.pass(FIVE_MINUTES).await;
    one.pass(FIVE_MINUTES + DAY).await;
    assert_eq!(
        kinds(&store.changes()),
        [
            (1, KeyChangeKind::Created),
            (2, KeyChangeKind::Prepared),
            (1, KeyChangeKind::Retired),
            (2, KeyChangeKind::Activated),
            (1, KeyChangeKind::Deleted),
        ]
    );
}

#[tokio::test]
async fn a_request_changes_nothing_until_the_new_key_is_active() {
    let (_, one) = started(1).await;
    let request = async || one.keys.request_rotation().await.expect("request");
    assert_eq!(request().await, RotationRequest::Accepted);
    assert_eq!(request().await, RotationRequest::AlreadyRunning);
    assert_eq!(one.pass(0).await, [(2, KeyChangeKind::Prepared)]);
    assert_eq!(request().await, RotationRequest::AlreadyRunning);
    assert_eq!(
        one.pass(FIVE_MINUTES).await,
        [(1, KeyChangeKind::Retired), (2, KeyChangeKind::Activated)]
    );
    assert_eq!(request().await, RotationRequest::Accepted);
    assert_eq!(one.pass(FIVE_MINUTES).await, [(3, KeyChangeKind::Prepared)]);
}

#[tokio::test]
async fn a_request_for_an_unknown_ring_fails() {
    let keys = ManagedKeys::new(MemoryKeyRingStore::new(), ring(), root(1));
    let error = keys.request_rotation().await.expect_err("no ring");
    assert!(matches!(error, ManagedKeyError::NoActiveKey(name) if name == RING));
}

#[tokio::test]
async fn a_cache_that_never_refreshes_still_opens_rows_of_a_new_key() {
    let (store, one) = started(1).await;
    let stale = instance(&store, root(1));
    stale.keys.refresh().await.expect("refresh");

    one.keys.request_rotation().await.expect("request");
    one.pass(0).await;
    one.pass(FIVE_MINUTES).await;
    one.keys.refresh().await.expect("refresh");
    one.store("row", b"secret").await;

    assert_eq!(one.rows.versions()["row"], 2);
    assert_eq!(stale.read("row").await.expect("open"), b"secret");
}

#[tokio::test]
async fn a_write_with_a_deleted_key_is_sealed_again_and_stored() {
    let (store, one) = started(1).await;
    let stale = instance(&store, root(1));
    stale.keys.refresh().await.expect("refresh");
    one.keys.request_rotation().await.expect("request");
    for seconds in [0, FIVE_MINUTES, FIVE_MINUTES + DAY] {
        one.pass(seconds).await;
    }
    assert_eq!(states(&store), [(2, KeyState::Active)]);

    stale.store("row", b"secret").await;
    assert_eq!(stale.rows.versions()["row"], 2);
    assert_eq!(one.read("row").await.expect("open"), b"secret");
}

#[tokio::test]
async fn a_row_that_moved_to_another_key_between_two_reads_opens() {
    let (store, one) = started(1).await;
    let old = seal(&one.keys.active_keys().await.expect("keys"), b"old");
    one.store("row", b"new").await;
    one.keys.request_rotation().await.expect("request");
    for seconds in [0, FIVE_MINUTES, FIVE_MINUTES + DAY] {
        one.pass(seconds).await;
    }
    let fresh = instance(&store, root(1));
    let reads = std::sync::atomic::AtomicUsize::new(0);
    let value = read(&fresh.keys, async || {
        let first = reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0;
        Ok(if first {
            Some(old.clone())
        } else {
            fresh.rows.get("row")
        })
    })
    .await
    .expect("open");
    assert_eq!(value.as_deref(), Some(b"new".as_slice()));

    let error = read(&fresh.keys, async || Ok(Some(old.clone())))
        .await
        .expect_err("a row that still names the deleted key");
    assert!(matches!(
        error,
        ManagedKeyError::MissingKey { version: 1, .. }
    ));
}

#[tokio::test]
async fn a_write_that_fails_for_another_reason_runs_once() {
    let (_, one) = started(1).await;
    let runs = std::sync::atomic::AtomicUsize::new(0);
    let result: Result<(), _> = one
        .keys
        .store_row(async |_| {
            runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err(RowWriteError::Other("disk full".into()))
        })
        .await;
    assert!(matches!(result, Err(ManagedKeyError::Storage(_))));
    assert_eq!(runs.into_inner(), 1);
}

#[tokio::test]
async fn a_new_root_key_wraps_every_data_key_again_and_the_old_one_can_go() {
    let (store, one) = started(1).await;
    one.store("row", b"secret").await;
    one.keys.request_rotation().await.expect("request");
    one.pass(0).await;

    let replaced = instance(&store, replaced_root(2, 1));
    assert_eq!(
        replaced.pass(1).await,
        [(1, KeyChangeKind::Rewrapped), (2, KeyChangeKind::Rewrapped)]
    );
    assert_eq!(replaced.pass(2).await, []);

    let only_new = instance(&store, root(2));
    assert_eq!(only_new.read("row").await.expect("open"), b"secret");

    one.keys
        .refresh()
        .await
        .expect("an instance without the new root key");
    assert_eq!(
        one.read("row").await.expect("its known keys stay"),
        b"secret"
    );
}

#[tokio::test]
async fn the_age_of_the_root_key_starts_again_only_when_another_root_key_wraps_the_ring() {
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let age = || exported(&snapshotter)[DATA_KEY_ROOT_KEY_AGE_SECONDS] / 86_400.0;
    let (store, one) = started(1).await;

    one.pass(91 * DAY).await;
    one.pass(92 * DAY).await;
    assert_eq!(states(&store).last(), Some(&(2, KeyState::Active)));
    one.pass(100 * DAY).await;
    assert_eq!(age(), 100.0);

    let both = instance(&store, replaced_root(2, 1));
    both.pass(366 * DAY).await;
    both.pass(376 * DAY).await;
    assert_eq!(age(), 10.0);

    let only_new = instance(&store, root(2));
    only_new.pass(386 * DAY).await;
    assert_eq!(age(), 20.0);
}

#[tokio::test]
async fn a_key_that_no_root_key_opens_stops_the_pass_and_makes_no_new_key() {
    let (store, one) = started(1).await;
    one.store("row", b"secret").await;
    one.keys.request_rotation().await.expect("request");
    let before = store.keys(&ring());

    let wrong = instance(&store, root(9));
    let time = PassTime::At(at(91 * DAY));
    for result in [
        wrong.rotation.pass(time).await.map(drop),
        wrong.rotation.start(time).await,
        wrong.read("row").await.map(drop),
        wrong.keys.active_keys().await.map(drop),
    ] {
        assert!(
            matches!(
                result,
                Err(ManagedKeyError::UnopenableKey { version: 1, .. })
            ),
            "{result:?}"
        );
    }
    assert_eq!(store.keys(&ring()), before);
    assert!(store.rotation_requested(&ring()));
}

#[tokio::test]
async fn one_pass_reseals_more_rows_than_fit_into_a_batch_and_passes_by_a_broken_one() {
    const ROWS: usize = 250;
    let (_, one) = started(1).await;
    for number in 0..ROWS {
        one.store(&format!("row-{number:03}"), b"secret").await;
    }
    break_row(&one, "row-000").await;
    one.keys.request_rotation().await.expect("request");
    one.pass(0).await;
    let report = one
        .rotation
        .pass(PassTime::At(at(FIVE_MINUTES)))
        .await
        .expect("pass");
    assert_eq!((report.resealed, report.unopenable_rows), (249, 1));

    assert_eq!(one.pass(FIVE_MINUTES + 2 * DAY).await, []);
    assert_eq!(one.rows.versions()["row-000"], 1);
    assert!(
        one.rows
            .versions()
            .values()
            .skip(1)
            .all(|version| *version == 2)
    );
}

async fn break_row(instance: &Instance, id: &str) {
    let mut row: EncryptedCredentials = instance.rows.get(id).expect("row");
    for field in row.fields.values_mut() {
        field.ciphertext[0] ^= 1;
    }
    instance.rows.put(id, row).await.expect("store");
}

#[tokio::test]
async fn a_reseal_that_is_dropped_before_its_commit_changes_nothing() {
    let (store, one) = started(1).await;
    one.store("row", b"secret").await;
    one.keys.request_rotation().await.expect("request");
    one.pass(0).await;
    let before = (store.keys(&ring()), one.rows.versions(), store.changes());
    {
        let time = PassTime::At(at(FIVE_MINUTES));
        let mut pass = Box::pin(one.rotation.pass(time));
        assert!(
            std::future::poll_fn(|context| {
                std::task::Poll::Ready(pass.as_mut().poll(context).is_pending())
            })
            .await
        );
    }
    assert_eq!(
        (store.keys(&ring()), one.rows.versions(), store.changes()),
        before
    );
    assert_eq!(one.pass(FIVE_MINUTES).await.len(), 2);
    assert_eq!(one.rows.versions()["row"], 2);
}

/// The metrics of the ring since the last call, as `name` or `name/label value`.
fn exported(snapshotter: &Snapshotter) -> BTreeMap<String, f64> {
    let in_ring = |label: &metrics::Label| (label.key(), label.value()) == ("ring", RING);
    snapshotter
        .snapshot()
        .into_vec()
        .into_iter()
        .filter(|(key, ..)| key.key().labels().any(in_ring))
        .map(|(key, _, _, value)| {
            let other = key.key().labels().find(|label| !in_ring(label));
            let name = other.map_or_else(
                || key.key().name().to_owned(),
                |label| format!("{}/{}", key.key().name(), label.value()),
            );
            let value = match value {
                DebugValue::Gauge(value) => value.into_inner(),
                DebugValue::Counter(value) => f64::from(u32::try_from(value).expect("small")),
                DebugValue::Histogram(_) => f64::NAN,
            };
            (name, value)
        })
        .collect()
}

#[tokio::test]
async fn the_metrics_show_age_delay_rows_changes_and_what_does_not_open() {
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let (store, one) = started(1).await;
    one.store("broken", b"secret").await;
    break_row(&one, "broken").await;
    one.store("row", b"secret").await;

    one.pass(DAY).await;
    let shown = exported(&snapshotter);
    assert_eq!(shown[DATA_KEY_AGE_SECONDS], 86_400.0);
    assert_eq!(shown[DATA_KEY_ROTATION_OVERDUE_SECONDS], 0.0);
    assert_eq!(shown[&format!("{DATA_KEY_ROWS}/1")], 2.0);
    assert_eq!(
        shown[&format!("{DATA_KEY_STATE_CHANGES_TOTAL}/created")],
        1.0
    );
    assert_eq!(
        shown[&format!("{DATA_KEY_STATE_CHANGES_TOTAL}/deleted")],
        0.0
    );

    one.keys.request_rotation().await.expect("request");
    one.pass(DAY).await;
    one.pass(DAY + FIVE_MINUTES).await;
    one.pass(DAY + FIVE_MINUTES + DAY + HOUR).await;
    let shown = exported(&snapshotter);
    assert_eq!(shown[DATA_KEY_ROTATION_OVERDUE_SECONDS], 3_600.0);
    assert_eq!(shown[DATA_KEY_AGE_SECONDS], 90_000.0);
    assert_eq!(shown[&format!("{DATA_KEY_ROWS}/1")], 1.0);
    assert_eq!(shown[&format!("{DATA_KEY_ROWS}/2")], 1.0);
    assert_eq!(shown[DATA_KEY_UNOPENABLE_ROWS], 1.0);
    assert_eq!(shown[DATA_KEY_UNOPENABLE_KEYS], 0.0);
    assert_eq!(
        shown[&format!("{DATA_KEY_STATE_CHANGES_TOTAL}/activated")],
        1.0
    );

    let wrong = instance(&store, root(9));
    wrong.keys.refresh().await.expect("refresh");
    assert_eq!(exported(&snapshotter)[DATA_KEY_UNOPENABLE_KEYS], 2.0);
}

/// Rows that name a key and cannot move to another one, like keyed hashes.
struct FixedRows(MemorySealedRows);

impl SealedRows<MemoryKeyRingStep> for FixedRows {
    type Cursor = ();
    const RESEALS: bool = false;

    async fn count_by_version(
        &self,
        step: &mut MemoryKeyRingStep,
    ) -> Result<BTreeMap<i32, u64>, ManagedKeyError> {
        self.0.count_by_version(step).await
    }

    async fn reseal(
        &self,
        _step: &mut MemoryKeyRingStep,
        _keys: &RingKeys,
        _after: Option<&()>,
        _limit: u32,
    ) -> Result<ResealBatch<()>, ManagedKeyError> {
        Ok(ResealBatch {
            resealed: 0,
            unopenable: 0,
            next: None,
        })
    }
}

#[tokio::test]
async fn a_ring_on_request_whose_rows_stay_rotates_only_on_request_and_shows_no_delay() {
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let store = MemoryKeyRingStore::new();
    let one = instance(&store, root(1));
    let schedule = RotationSchedule {
        rotate_after: None,
        ..RotationSchedule::default()
    };
    let rotation = KeyRotation::new(
        one.keys.clone(),
        FixedRows(one.rows.clone()),
        MemoryKeyChangeLog,
        schedule,
    )
    .expect("schedule");
    let pass = async |seconds| {
        let report = rotation
            .pass(PassTime::At(at(seconds)))
            .await
            .expect("pass");
        kinds(&report.changes)
    };
    rotation.start(PassTime::At(at(0))).await.expect("start");
    one.store("row", b"secret").await;
    assert_eq!(pass(1_000 * DAY).await, []);

    one.keys.request_rotation().await.expect("request");
    pass(1_000 * DAY).await;
    pass(1_001 * DAY).await;
    assert_eq!(pass(2_000 * DAY).await, []);
    assert_eq!(
        states(&store),
        [(1, KeyState::Retiring), (2, KeyState::Active)]
    );
    assert_eq!(one.read("row").await.expect("open"), b"secret");
    let shown = exported(&snapshotter);
    assert_eq!(shown[DATA_KEY_ROTATION_OVERDUE_SECONDS], 0.0);
    assert!(!shown.contains_key(DATA_KEY_AGE_SECONDS));
    assert_eq!(
        shown[DATA_KEY_ROOT_KEY_AGE_SECONDS],
        2_000.0 * 86_400.0,
        "a new data key under the same root key starts no new age"
    );
}

#[tokio::test]
async fn a_lookup_reads_every_key_past_a_cache_from_before_the_rotation() {
    let (store, first) = started(1).await;
    let stale = instance(&store, root(1));
    assert!(matches!(
        ManagedKeys::new(MemoryKeyRingStore::new(), ring(), root(1)).lookup_keys_now(),
        Err(ManagedKeyError::NoActiveKey(_))
    ));
    stale.keys.refresh().await.expect("refresh");
    first.keys.request_rotation().await.expect("request");
    first.pass(0).await;
    first.pass(DAY / 2).await;
    let keys = stale.keys.lookup_keys_now().expect("lookup");
    assert_eq!(keys.versions().collect::<Vec<_>>(), [1, 2]);
    assert_eq!(keys.active_version(), 2);
}

#[tokio::test]
async fn a_lookup_fails_on_a_closed_key_unless_no_row_can_name_it() {
    let (store, first) = started(1).await;
    let other = instance(&store, root(2));
    assert!(matches!(
        other.keys.lookup_keys_now(),
        Err(ManagedKeyError::NoActiveKey(_) | ManagedKeyError::UnopenableKey { .. })
    ));
    let mut step = store
        .begin(&ring(), PassTime::At(at(0)))
        .await
        .expect("begin");
    let prepared = StoredKey {
        version: 2,
        state: KeyState::Prepared,
        wrapped: vec![7; 60],
        state_changed_at: at(0),
    };
    step.insert_key(&prepared).await.expect("insert");
    step.commit().await.expect("commit");
    assert!(first.keys.lookup_keys_now().is_ok());

    let mut step = store
        .begin(&ring(), PassTime::At(at(0)))
        .await
        .expect("begin");
    step.activate(2, at(0)).await.expect("activate");
    step.commit().await.expect("commit");
    assert!(first.keys.lookup_keys_now().is_err());
}

#[test]
fn a_schedule_that_activates_before_a_refresh_is_rejected() {
    let with = |activation_wait, refresh_interval| RotationSchedule {
        activation_wait: Duration::from_secs(activation_wait),
        refresh_interval: Duration::from_secs(refresh_interval),
        ..RotationSchedule::default()
    };
    assert_eq!(with(60, 60).validate(), Ok(()));
    assert_eq!(with(60, 0).validate(), Err(ScheduleError::Zero));

    let store = MemoryKeyRingStore::new();
    let rejected = KeyRotation::new(
        ManagedKeys::new(store.clone(), ring(), root(1)),
        store.rows(&ring()),
        MemoryKeyChangeLog,
        with(59, 60),
    );
    assert!(matches!(
        rejected.map(drop),
        Err(ManagedKeyError::Schedule(
            ScheduleError::ActivatesBeforeRefresh
        ))
    ));
}

#[test]
fn ring_names_are_bounded_identifiers() {
    assert!(RingName::new("erasure_hash2").is_ok());
    assert!(RingName::new("a".repeat(48)).is_ok());
    let too_long = "a".repeat(49);
    for name in ["", "A", "2fa", "a-b", "a b", too_long.as_str()] {
        assert!(RingName::new(name).is_err(), "{name}");
    }
}

#[tokio::test]
async fn debug_output_shows_no_key() {
    let (_, one) = started(1).await;
    let keys: Arc<_> = one.keys.active_keys().await.expect("keys");
    let row = seal(&keys, b"secret");
    assert_eq!(opened(&keys, &row), b"secret");
    let raw = format!("{:?}", keys.expose(1).expect("key"));
    let shown = format!("{keys:?}");
    assert!(!shown.contains(raw.trim_matches(['[', ']'])), "{shown}");
}

#[tokio::test(start_paused = true)]
async fn the_supervised_loops_run_until_shutdown() {
    use baukit_runtime::ShutdownToken;

    let (store, one) = started(1).await;
    one.keys.request_rotation().await.expect("request");
    let shutdown = ShutdownToken::new(Duration::from_secs(5));
    let stop = async {
        tokio::time::sleep(Duration::from_secs(30)).await;
        shutdown.trigger();
    };
    let (rotation, refresh, ()) = tokio::join!(
        one.rotation.run("data_key_rotation", &shutdown),
        one.rotation.run_refresh("data_key_refresh", &shutdown),
        stop
    );
    rotation.expect("rotation loop");
    refresh.expect("refresh loop");
    assert_eq!(
        states(&store),
        [(1, KeyState::Active), (2, KeyState::Prepared)]
    );
    assert!(one.keys.refresh().await.expect("keys").holds(2));
}

#[tokio::test]
async fn a_record_of_an_old_key_is_sealed_again_with_the_active_key() {
    let (_, one) = started(1).await;
    let secrets = CredentialSecrets::new()
        .with("access_token", b"access".to_vec())
        .and_then(|secrets| secrets.with("refresh_token", b"refresh".to_vec()))
        .expect("secrets");
    let first = one.keys.active_keys().await.expect("keys");
    let old = first
        .cipher()
        .seal_record(Uuid::from_u128(1), &secrets)
        .expect("seal");
    one.keys.request_rotation().await.expect("request");
    one.pass(0).await;
    one.pass(FIVE_MINUTES).await;

    let keys = one.keys.refresh().await.expect("keys");
    let sealed = keys.seal_again(&old).expect("seal").expect("it opens");
    assert_eq!(sealed.key_version, 2);
    assert!(keys.cipher().open_record(&sealed).expect("open") == secrets);

    let mut incomplete = old;
    incomplete.fields.remove("refresh_token");
    assert_eq!(keys.seal_again(&incomplete).expect("no failure"), None);
}

#[tokio::test]
async fn a_record_is_sealed_again_only_for_its_owner() {
    let (_, one) = started(1).await;
    let (owner, stranger) = (Uuid::from_u128(1), Uuid::from_u128(2));
    let secrets = CredentialSecrets::new()
        .with("access_token", b"access".to_vec())
        .expect("secrets");
    let first = one.keys.active_keys().await.expect("keys");
    let old = first
        .cipher()
        .seal_record_for(owner, Uuid::from_u128(3), &secrets)
        .expect("seal");
    one.keys.request_rotation().await.expect("request");
    one.pass(0).await;
    one.pass(FIVE_MINUTES).await;

    let keys = one.keys.refresh().await.expect("keys");
    let sealed = keys
        .seal_again_for(owner, &old)
        .expect("seal")
        .expect("it opens");
    assert_eq!(sealed.key_version, 2);
    let opened = keys.cipher().open_record_for(owner, &sealed).expect("open");
    assert!(opened == secrets);
    assert!(
        keys.cipher().open_record_for(stranger, &sealed).is_err(),
        "the new record belongs to its owner too"
    );

    assert_eq!(
        keys.seal_again_for(stranger, &old).expect("no failure"),
        None
    );
    assert_eq!(keys.seal_again(&old).expect("no failure"), None);
}

#[tokio::test]
async fn an_in_use_retiring_key_does_not_block_deleting_a_later_unused_key() {
    let (store, one) = started(1).await;
    one.store("broken", b"secret").await;
    break_row(&one, "broken").await;

    one.keys.request_rotation().await.expect("request 1");
    one.pass(0).await;
    one.pass(FIVE_MINUTES).await;

    one.keys.request_rotation().await.expect("request 2");
    one.pass(FIVE_MINUTES).await;
    one.pass(2 * FIVE_MINUTES).await;

    assert_eq!(
        one.pass(2 * FIVE_MINUTES + DAY).await,
        [(2, KeyChangeKind::Deleted)]
    );
    assert_eq!(
        states(&store),
        [(1, KeyState::Retiring), (3, KeyState::Active)]
    );
}
