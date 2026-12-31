//! The PendingAction trace test.
//!
//! An assistant asks, a device approves and jobs send, while the user edits the object, revokes and
//! reconnects the assistant in a seeded random order, also inside the transaction of an approval. It
//! runs the real services on PostgreSQL. With `BAUKIT_TRACE_DIR` set, every seed writes
//! `PendingAction/<test>-<seed>.ndjson`, which `models/trace-check.sh` checks against
//! `PendingActionTrace.tla`.

use std::{
    collections::HashMap,
    num::NonZeroU32,
    sync::{Arc, Mutex, MutexGuard},
};

use baukit_auth::{
    access::Caller,
    ask_first::AskFirstChange,
    client_grant::{ClientGrantChange, LimitChange, RecheckError, erase_owner_client_grants},
    pending_action::{
        ActionRun, ActionRunner, NewPendingAction, PENDING_ACTION_LIFETIME, PendingAction,
        PendingActionError, PendingActionState, PendingActionStore as _, PendingActionStoreError,
        PostgresPendingActionStore, claim_approved_send, erase_owner_pending_actions,
        purge_pending_actions, recheck_approved_send, record_refused_send,
    },
};
use baukit_core::clock::Clock as _;
use baukit_test::DifferentialRng;
use baukit_trace::{SelectedTraceSink, TraceRun, TraceSink as _, trace_event};
use jiff::{SignedDuration, Timestamp, tz::Offset};
use serde_json::json;
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::{
    credential_recheck::{fixture, instant, owner},
    pending_notes::{
        MovedClock, NOTES_DELETE, NOTES_READ, Product, TestError, credential_id, note_of, prepare,
        session,
    },
};

const MODEL: &str = "PendingAction";
const DEVICE: &str = "d1";
const AGENT: &str = "agent";
const USER: &str = "owner";
const WORKER: &str = "worker";
const SEEDS: u64 = 24;
const STEPS: usize = 60;
const MAX_ACTIONS: usize = 18;
const WRITES_PER_DAY: NonZeroU32 = NonZeroU32::new(2).unwrap();
const KINDS: [&str; 2] = ["write", "send"];

fn small(count: usize) -> u32 {
    u32::try_from(count).expect("a small number")
}

struct Tracked {
    grants: Vec<Uuid>,
    is_dead: bool,
    asks_first: bool,
    version: i64,
    actions: Vec<Asked>,
    direct: Option<Caller>,
    phase: Phase,
    rng: DifferentialRng,
    interleaved: usize,
    refused: usize,
    ran: usize,
    crashed: usize,
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Arrived,
    Outdated,
    Written,
    Checked,
}

struct Asked {
    id: Uuid,
    grant: usize,
    kind: &'static str,
    expires_at: Timestamp,
    is_pending: bool,
    is_expired: bool,
    has_job: bool,
}

/// The account, its object and what the model knows about them. The runner shares it, to change them
/// inside an approval.
struct Account {
    product: Product,
    owner_id: Uuid,
    note_id: Uuid,
    sink: SelectedTraceSink,
    tracked: Mutex<Tracked>,
}

impl Account {
    async fn new(pool: &PgPool, seed: u64, sink: SelectedTraceSink) -> Result<Self, TestError> {
        let product = Product::new(pool, instant())?;
        let owner_id = owner(pool).await?;
        let caller = product.assistant(owner_id).await?;
        let grant = credential_id(caller.via().ok_or("a grant")?);
        let account = Self {
            note_id: product.add_note(owner_id).await?,
            product,
            owner_id,
            sink,
            tracked: Mutex::new(Tracked {
                grants: vec![grant],
                is_dead: false,
                asks_first: true,
                version: 1,
                actions: Vec::new(),
                direct: None,
                phase: Phase::Arrived,
                rng: DifferentialRng::new(seed),
                interleaved: 0,
                refused: 0,
                ran: 0,
                crashed: 0,
            }),
        };
        account.allow(grant, AskFirstChange::keep()).await?;
        Ok(account)
    }

    fn tracked(&self) -> MutexGuard<'_, Tracked> {
        self.tracked.lock().expect("tracked state")
    }

    fn below(&self, limit: usize) -> usize {
        let limit = u64::try_from(limit).expect("a small number");
        usize::try_from(self.tracked().rng.below(limit)).expect("a small number")
    }

    fn grant(&self) -> (Uuid, usize) {
        let tracked = self.tracked();
        let number = tracked.grants.len();
        (tracked.grants[number - 1], number)
    }

    async fn allow(&self, grant: Uuid, ask_first: AskFirstChange) -> Result<(), TestError> {
        let change = ClientGrantChange {
            write_limit_per_day: LimitChange::Set(WRITES_PER_DAY),
            ..self.product.change(&[NOTES_READ, NOTES_DELETE], ask_first)
        };
        self.product
            .grants
            .change(self.owner_id, grant, change)
            .await?;
        Ok(())
    }

    async fn used(&self) -> Result<i64, TestError> {
        let day = Offset::UTC.to_datetime(self.product.clock.now()).date();
        Ok(sqlx::query_scalar(
            "SELECT coalesce(sum(writes), 0)::bigint FROM credential_usage
             WHERE credential_id = $1 AND day = $2::text::date",
        )
        .bind(self.grant().0)
        .bind(day.to_string())
        .fetch_one(&self.product.pool)
        .await?)
    }

    async fn revoke(&self) -> Result<(), TestError> {
        if self.tracked().is_dead {
            return Ok(());
        }
        let grant = self.grant().0;
        self.product.grants.revoke(self.owner_id, grant).await?;
        self.tracked().is_dead = true;
        trace_event!(self.sink, model: MODEL, node: USER, event: "Revoke", args: {}, state: {});
        Ok(())
    }

    async fn reconnect(&self) -> Result<(), TestError> {
        if !self.tracked().is_dead {
            return Ok(());
        }
        let grants = &self.product.grants;
        let grant = grants.reconnect(self.owner_id, self.grant().0).await?;
        self.allow(grant.id, AskFirstChange::keep()).await?;
        {
            let mut tracked = self.tracked();
            tracked.grants.push(grant.id);
            tracked.is_dead = false;
            tracked.asks_first = true;
        }
        trace_event!(self.sink, model: MODEL, node: USER, event: "Reconnect",
            args: {}, state: { grant: small(self.grant().1) });
        Ok(())
    }

    async fn change_ask_first(&self) -> Result<(), TestError> {
        let asks_first = !self.tracked().asks_first;
        if self.tracked().is_dead {
            return Ok(());
        }
        let chosen = asks_first.then_some("notes:delete");
        self.allow(self.grant().0, AskFirstChange::set(chosen))
            .await?;
        self.tracked().asks_first = asks_first;
        trace_event!(self.sink, model: MODEL, node: USER, event: "ChangeAskFirst",
            args: {}, state: { asks: asks_first });
        Ok(())
    }

    async fn edit(&self) -> Result<(), TestError> {
        sqlx::query("UPDATE notes SET version = version + 1 WHERE id = $1")
            .bind(self.note_id)
            .execute(&self.product.pool)
            .await?;
        self.tracked().version += 1;
        trace_event!(self.sink, model: MODEL, node: USER, event: "Edit", args: {}, state: {});
        Ok(())
    }

    async fn wait(&self) -> Result<(), TestError> {
        let used = self.used().await?;
        let day = |now: Timestamp| Offset::UTC.to_datetime(now).date();
        let before = self.product.clock.now();
        self.product.clock.advance(PENDING_ACTION_LIFETIME / 2);
        let now = self.product.clock.now();
        let expired = self.mark(
            |asked| asked.is_pending && !asked.is_expired && asked.expires_at <= now,
            |asked| asked.is_expired = true,
        );
        for index in expired {
            trace_event!(self.sink, model: MODEL, node: USER, event: "Expire",
                args: { action: small(index + 1) }, state: {});
        }
        if used > 0 && day(before) != day(now) {
            trace_event!(self.sink, model: MODEL, node: USER, event: "NextDay", args: {}, state: {});
        }
        Ok(())
    }

    /// Something that the user or the clock does between two steps of an approval.
    async fn interleave(&self, may_edit: bool) -> Result<(), TestError> {
        let step = self.below(12);
        if step < 4 {
            self.tracked().interleaved += 1;
        }
        match step {
            0 => self.revoke().await,
            1 => self.change_ask_first().await,
            2 => self.wait().await,
            3 if may_edit => self.edit().await,
            _ => Ok(()),
        }
    }

    /// Changes the actions that match and returns their indexes.
    fn mark(&self, matches: impl Fn(&Asked) -> bool, change: impl Fn(&mut Asked)) -> Vec<usize> {
        let mut tracked = self.tracked();
        let mut marked = Vec::new();
        for (index, asked) in tracked.actions.iter_mut().enumerate() {
            if matches(asked) {
                change(asked);
                marked.push(index);
            }
        }
        marked
    }

    async fn close_expired(&self, grant: Option<usize>) {
        let closed = self.mark(
            |asked| {
                asked.is_pending
                    && asked.is_expired
                    && grant.is_none_or(|grant| grant == asked.grant)
            },
            |asked| asked.is_pending = false,
        );
        for index in closed {
            trace_event!(self.sink, model: MODEL, node: USER, event: "Purge",
                args: { action: small(index + 1) }, state: {});
        }
    }
}

/// Runs an approved action and lets the user act before and after its write.
struct Interleaving(Arc<Account>);

fn failed(error: TestError) -> PendingActionStoreError {
    PendingActionStoreError::new(error)
}

impl ActionRunner for Interleaving {
    type Done = ();

    async fn begin(
        &self,
        pool: &PgPool,
    ) -> Result<Transaction<'static, Postgres>, PendingActionStoreError> {
        pool.begin().await.map_err(PendingActionStoreError::new)
    }

    async fn run_in(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        _caller: &Caller,
        action: &PendingAction,
    ) -> Result<ActionRun<()>, PendingActionStoreError> {
        let account = &self.0;
        trace_event!(account.sink, model: MODEL, node: DEVICE, event: "Claim",
            args: {}, state: { phase: "claimed" });
        account.interleave(true).await.map_err(failed)?;
        let (note_id, version) = note_of(action).ok_or_else(|| failed("a note".into()))?;
        let is_current = sqlx::query_scalar::<_, Uuid>(
            "UPDATE notes SET version = version
             WHERE owner_id = $1 AND id = $2 AND version = $3 RETURNING id",
        )
        .bind(action.owner_id)
        .bind(note_id)
        .bind(version)
        .fetch_optional(&mut **transaction)
        .await
        .map_err(PendingActionStoreError::new)?
        .is_some();
        if !is_current {
            account.tracked().phase = Phase::Outdated;
            return Ok(ActionRun::Outdated);
        }
        account.tracked().phase = Phase::Written;
        trace_event!(account.sink, model: MODEL, node: DEVICE, event: "Write",
            args: {}, state: { phase: "written" });
        account.interleave(false).await.map_err(failed)?;
        Ok(ActionRun::Done(()))
    }

    async fn record_in(
        &self,
        _connection: &mut PgConnection,
        _caller: &Caller,
        _action: &PendingAction,
        _done: &(),
        _at: Timestamp,
    ) -> Result<(), PendingActionStoreError> {
        self.0.tracked().phase = Phase::Checked;
        trace_event!(self.0.sink, model: MODEL, node: DEVICE, event: "Recheck",
            args: {}, state: { phase: "checked" });
        Ok(())
    }

    async fn record_rejection_in(
        &self,
        _connection: &mut PgConnection,
        _action: &PendingAction,
        _at: Timestamp,
    ) -> Result<(), PendingActionStoreError> {
        Ok(())
    }
}

struct World {
    account: Arc<Account>,
    store: PostgresPendingActionStore<Interleaving, MovedClock>,
    callers: HashMap<usize, Caller>,
}

impl World {
    async fn new(pool: &PgPool, seed: u64, sink: SelectedTraceSink) -> Result<Self, TestError> {
        let account = Arc::new(Account::new(pool, seed, sink).await?);
        let clock = account.product.clock.clone();
        let runner = Interleaving(Arc::clone(&account));
        Ok(Self {
            store: PostgresPendingActionStore::new(pool.clone(), runner).with_clock(clock),
            account,
            callers: HashMap::new(),
        })
    }

    /// The assistant as the door saw it, also after a revoke.
    async fn caller(&mut self) -> Result<Option<(usize, Caller)>, TestError> {
        let number = self.account.grant().1;
        if !self.account.tracked().is_dead {
            let caller = self
                .account
                .product
                .assistant(self.account.owner_id)
                .await?;
            self.callers.insert(number, caller);
        }
        Ok(self
            .callers
            .get(&number)
            .map(|caller| (number, caller.clone())))
    }

    async fn ask(&mut self) -> Result<(), TestError> {
        let kind = KINDS[self.account.below(KINDS.len())];
        let Some((grant, caller)) = self.caller().await? else {
            return Ok(());
        };
        let (asks_first, version, count) = {
            let tracked = self.account.tracked();
            (tracked.asks_first, tracked.version, tracked.actions.len())
        };
        if !asks_first || count == MAX_ACTIONS {
            return Ok(());
        }
        let payload = json!({"noteId": self.account.note_id, "version": version});
        let owner_id = self.account.owner_id;
        let question = NewPendingAction::new(owner_id, &caller, kind, &[NOTES_DELETE], payload)?
            .about(&self.account.note_id.to_string());
        let action = match self.store.ask(question).await {
            Err(PendingActionError::Rejected) => return Ok(()),
            answer => answer?,
        };
        self.account.close_expired(Some(grant)).await;
        let number = {
            let mut tracked = self.account.tracked();
            if tracked.actions.iter().any(|asked| asked.id == action.id) {
                return Ok(());
            }
            for older in &mut tracked.actions {
                if older.grant == grant && older.kind == kind {
                    older.is_pending = false;
                }
            }
            tracked.actions.push(Asked {
                id: action.id,
                grant,
                kind,
                expires_at: action.expires_at,
                is_pending: true,
                is_expired: false,
                has_job: false,
            });
            tracked.actions.len()
        };
        trace_event!(self.account.sink, model: MODEL, node: AGENT, event: "Ask",
            args: { grant: small(grant), kind: kind }, state: { action: small(number) });
        Ok(())
    }

    fn pick(&self) -> Option<(usize, Uuid)> {
        let count = self.account.tracked().actions.len();
        let index = count.checked_sub(1 + self.account.below(4))?;
        Some((index, self.account.tracked().actions[index].id))
    }

    async fn approve(&self) -> Result<(), TestError> {
        let account = &self.account;
        let Some((index, id)) = self.pick() else {
            return Ok(());
        };
        account.tracked().phase = Phase::Arrived;
        trace_event!(account.sink, model: MODEL, node: DEVICE, event: "Approve",
            args: { action: small(index + 1) }, state: {});
        let answer = self.store.approve(&session(), account.owner_id, id).await;
        let phase = account.tracked().phase;
        match (phase, answer) {
            (Phase::Arrived, Err(PendingActionError::Decided(_))) => {
                trace_event!(account.sink, model: MODEL, node: DEVICE, event: "Claim",
                    args: {}, state: { phase: "idle" });
            }
            (Phase::Outdated, Err(PendingActionError::Outdated)) => {
                trace_event!(account.sink, model: MODEL, node: DEVICE, event: "Write",
                    args: {}, state: { phase: "idle" });
            }
            (Phase::Written, Err(PendingActionError::LimitReached(_))) => {
                account.tracked().refused += 1;
                trace_event!(account.sink, model: MODEL, node: DEVICE, event: "Recheck",
                    args: {}, state: { phase: "idle" });
            }
            (Phase::Outdated | Phase::Written, Err(PendingActionError::Decided(state))) => {
                {
                    let mut tracked = account.tracked();
                    tracked.refused += 1;
                    tracked.actions[index].is_pending = false;
                }
                if phase == Phase::Outdated {
                    trace_event!(account.sink, model: MODEL, node: DEVICE, event: "Write",
                        args: {}, state: { phase: "cancelling" });
                } else {
                    trace_event!(account.sink, model: MODEL, node: DEVICE, event: "Recheck",
                        args: {}, state: { phase: "cancelling" });
                }
                trace_event!(account.sink, model: MODEL, node: DEVICE, event: "Cancel",
                    args: {}, state: { state: state.as_str() });
            }
            (Phase::Checked, Ok(action)) => {
                assert_eq!(action.state, PendingActionState::Done);
                {
                    let mut tracked = account.tracked();
                    tracked.ran += 1;
                    let asked = &mut tracked.actions[index];
                    asked.is_pending = false;
                    asked.has_job = asked.kind == "send";
                }
                let used = account.used().await?;
                trace_event!(account.sink, model: MODEL, node: DEVICE, event: "Commit",
                    args: {}, state: { used: used });
                trace_event!(account.sink, model: MODEL, node: DEVICE, event: "Answer",
                    args: {}, state: {});
            }
            (_, Err(error)) => return Err(error.into()),
            (_, Ok(_)) => return Err("an approval skipped a step".into()),
        }
        Ok(())
    }

    async fn reject(&self) -> Result<(), TestError> {
        let Some((index, id)) = self.pick() else {
            return Ok(());
        };
        let owner_id = self.account.owner_id;
        match self.store.reject(&session(), owner_id, id).await {
            Ok(_) => {
                self.account.tracked().actions[index].is_pending = false;
                trace_event!(self.account.sink, model: MODEL, node: USER, event: "Reject",
                    args: { action: small(index + 1) }, state: {});
                Ok(())
            }
            Err(PendingActionError::Decided(_)) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    fn queued_job(&self) -> Option<(usize, Uuid)> {
        let tracked = self.account.tracked();
        let found = tracked.actions.iter().position(|asked| asked.has_job)?;
        Some((found, tracked.actions[found].id))
    }

    /// Whether the worker dies here. The queue then runs the job again.
    async fn crashes(&self, index: usize) -> bool {
        let account = &self.account;
        if account.below(4) > 0 {
            return false;
        }
        account.tracked().crashed += 1;
        trace_event!(account.sink, model: MODEL, node: WORKER, event: "JobCrash",
            args: { action: small(index + 1) }, state: {});
        true
    }

    fn end_job(&self, index: usize) {
        self.account.tracked().actions[index].has_job = false;
    }

    async fn run_job(&self) -> Result<bool, TestError> {
        let account = &self.account;
        let Some((index, id)) = self.queued_job() else {
            return Ok(false);
        };
        let Product { pool, clock, .. } = &account.product;
        let claim = claim_approved_send(pool, account.owner_id, id, clock).await?;
        trace_event!(account.sink, model: MODEL, node: WORKER, event: "ClaimSend",
            args: { action: small(index + 1) }, state: { claimed: claim.is_some() });
        let Some(claim) = claim else {
            self.end_job(index);
            return Ok(true);
        };
        if self.crashes(index).await {
            return Ok(true);
        }
        let mut transaction = pool.begin().await?;
        let checked = recheck_approved_send(&mut transaction, &claim, &[], clock).await;
        transaction.commit().await?;
        let refusal = match checked {
            Ok(_) => None,
            Err(error @ (RecheckError::GrantRequired(_) | RecheckError::PermissionDenied)) => {
                error.refusal_code()
            }
            Err(error) => return Err(error.into()),
        };
        trace_event!(account.sink, model: MODEL, node: WORKER, event: "RunJob",
            args: { action: small(index + 1), sent: refusal.is_none() }, state: {});
        if let Some(code) = refusal {
            record_refused_send(pool, claim, code, clock).await?;
        } else if self.crashes(index).await {
            return Ok(true);
        } else {
            trace_event!(account.sink, model: MODEL, node: WORKER, event: "FinishJob",
                args: { action: small(index + 1) }, state: {});
        }
        self.end_job(index);
        Ok(true)
    }

    async fn write_directly(&mut self) -> Result<(), TestError> {
        let waiting = self.account.tracked().direct.take();
        let Some(caller) = waiting else {
            let checked = self.caller().await?;
            let may_write = {
                let tracked = self.account.tracked();
                !tracked.is_dead && !tracked.asks_first
            };
            if let Some((_, caller)) = checked
                && may_write
            {
                assert!(!caller.asks_first(NOTES_DELETE));
                self.account.tracked().direct = Some(caller);
                trace_event!(self.account.sink, model: MODEL, node: AGENT, event: "DirectCheck",
                    args: {}, state: {});
            }
            return Ok(());
        };
        let product = &self.account.product;
        let mut transaction = product.pool.begin().await?;
        let rechecked = caller
            .recheck(
                &mut transaction,
                self.account.owner_id,
                &[NOTES_DELETE],
                &product.clock,
            )
            .await;
        match rechecked {
            Ok(()) => transaction.commit().await?,
            Err(
                RecheckError::GrantRequired(_)
                | RecheckError::MustAskFirst(_)
                | RecheckError::LimitReached(_),
            ) => transaction.rollback().await?,
            Err(error) => return Err(error.into()),
        }
        let used = self.account.used().await?;
        trace_event!(self.account.sink, model: MODEL, node: AGENT, event: "DirectCommit",
            args: {}, state: { used: used });
        Ok(())
    }

    async fn purge(&self) -> Result<(), TestError> {
        let product = &self.account.product;
        let now = product.clock.now();
        let before = now - SignedDuration::from_hours(1000 * 24);
        let limit = NonZeroU32::new(1000).ok_or("a limit")?;
        let mut connection = product.pool.acquire().await?;
        purge_pending_actions(&mut connection, now, before, limit).await?;
        self.account.close_expired(None).await;
        Ok(())
    }

    async fn erase(&self) -> Result<(), TestError> {
        let (account, pool) = (&self.account, &self.account.product.pool);
        trace_event!(account.sink, model: MODEL, node: USER, event: "EraseBegin", args: {}, state: {});
        let mut transaction = pool.begin().await?;
        erase_owner_pending_actions(&mut *transaction, account.owner_id).await?;
        erase_owner_client_grants(&mut *transaction, account.owner_id).await?;
        transaction.commit().await?;
        trace_event!(account.sink, model: MODEL, node: USER, event: "EraseCommit",
            args: {}, state: {});
        Ok(())
    }

    async fn step(&mut self) -> Result<(), TestError> {
        let step = self.account.below(24);
        match step {
            0..=5 => self.ask().await,
            6..=11 => self.approve().await,
            12 => self.reject().await,
            13 | 14 => self.run_job().await.map(|_| ()),
            15..=17 => self.write_directly().await,
            18 => self.purge().await,
            19 => self.account.wait().await,
            20 => self.account.edit().await,
            21 => self.account.change_ask_first().await,
            22 => self.account.revoke().await,
            _ => self.account.reconnect().await,
        }
    }
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn pending_action_trace_matches_the_model() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    prepare(&pool).await?;
    let (mut ran, mut refused, mut interleaved, mut crashed) = (0, 0, 0, 0);
    for seed in 0..SEEDS {
        let run = TraceRun::new("pending_action_trace_matches_the_model", seed)?;
        let mut world = World::new(&pool, seed, SelectedTraceSink::from_env(run)).await?;
        for _ in 0..STEPS {
            world.step().await?;
        }
        world.erase().await?;
        while world.run_job().await? {}
        world.account.sink.finish().await?;
        let tracked = world.account.tracked();
        ran += tracked.ran;
        crashed += tracked.crashed;
        refused += tracked.refused;
        interleaved += tracked.interleaved;
    }
    assert!(ran > 0, "no seed ran an approved action");
    assert!(crashed > 0, "no seed stopped the job of a send");
    assert!(refused > 0, "no seed refused an approval at its recheck");
    assert!(
        interleaved > 0,
        "no seed changed anything inside an approval"
    );
    Ok(())
}
