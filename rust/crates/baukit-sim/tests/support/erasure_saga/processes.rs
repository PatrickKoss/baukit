//! The processes of the saga as futures the simulation polls by hand: erase requests, guarded
//! product writes and identity-job attempts. Each one stops at a gate, so the driver decides when
//! it goes on, and dropping the future is the crash of that process.

use std::{
    collections::BTreeSet,
    future::poll_fn,
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    task::{Context, Poll, Waker},
    time::Duration,
};

use baukit_erasure::{
    ErasureError, ErasureOutcome, ErasureService, ErasureStore as _, IdentityAccountDeleter,
    IdentityDeletionError, IdentityDeletionHandler, IdentityRetention, MemoryErasureService,
    MemoryErasureStore, MemoryUnitOfWork, ProductErasure, observe_deletion_status,
    test_support::started_memory_store,
};
use baukit_jobs::{
    ClaimedJob, JobCancellation, JobError, JobHandler as _, JobLease, MemoryJobStore,
};
use baukit_sim::SimClock;
use jiff::Timestamp;

pub const SUBJECT: &str = "alice";
pub const MAX_ATTEMPTS: u32 = 2;
const PROVIDER: &str = "sim";
/// More yields than the first key of a ring takes.
const START_POLLS: usize = 100;
const INLINE_TIMEOUT: Duration = Duration::from_secs(30);
const OUTAGE: Duration = Duration::from_secs(10);

pub type Store = MemoryErasureStore<SimClock>;
pub type Rows = Shared<BTreeSet<i64>>;
type Process<T> = Pin<Box<dyn Future<Output = T> + Send>>;

pub fn store(jobs: MemoryJobStore, clock: SimClock) -> Result<Store, ErasureError> {
    let mut started = process(started_memory_store(jobs));
    let store = (0..START_POLLS)
        .find_map(|_| poll(&mut started))
        .ok_or(ErasureError::Configuration)??;
    Ok(store.with_clock(clock))
}

/// The idempotency key with number `key`.
fn idempotency_key(key: usize) -> String {
    format!("simulated-erasure-{key:04}")
}

/// A process outside tokio's cooperative budget: the driver polls many of them in one task, and a
/// spent budget would make a free lock look taken.
fn process<T>(future: impl Future<Output = T> + Send + 'static) -> Process<T> {
    Box::pin(tokio::task::unconstrained(future))
}

/// Runs `process` until it ends or waits.
fn poll<T>(process: &mut Process<T>) -> Option<T> {
    match process
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(output) => Some(output),
        Poll::Pending => None,
    }
}

#[derive(Debug, Default)]
pub struct Shared<T>(Arc<Mutex<T>>);

impl<T> Clone for Shared<T> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<T> Shared<T> {
    pub fn new(value: T) -> Self {
        Self(Arc::new(Mutex::new(value)))
    }

    pub fn lock(&self) -> MutexGuard<'_, T> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Where a process stops: it leaves `A` and waits for the driver's `B`.
struct Gate<A, B>(Shared<(Option<A>, Option<B>)>);

impl<A, B> Clone for Gate<A, B> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<A: Clone, B> Gate<A, B> {
    fn new() -> Self {
        Self(Shared::new((None, None)))
    }

    async fn pass(&self, arrival: A) -> B {
        self.0.lock().0 = Some(arrival);
        poll_fn(|_| {
            let mut state = self.0.lock();
            match state.1.take() {
                Some(answer) => {
                    state.0 = None;
                    Poll::Ready(answer)
                }
                None => Poll::Pending,
            }
        })
        .await
    }

    fn arrival(&self) -> Option<A> {
        self.0.lock().0.clone()
    }

    fn open(&self, answer: B) {
        self.0.lock().1 = Some(answer);
    }
}

/// The identity provider's answer to one deletion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    Answer {
        status: u16,
        missing: bool,
    },
    /// The client's circuit is open, so no request was sent.
    Down,
}

/// One caller's connection to the identity provider.
#[derive(Clone)]
struct Provider(Gate<(), Reply>);

impl IdentityAccountDeleter for Provider {
    async fn delete_account(&self, _subject: &str) -> Result<(), IdentityDeletionError> {
        match self.0.pass(()).await {
            Reply::Answer { status, missing } => observe_deletion_status(status, missing),
            Reply::Down => Err(IdentityDeletionError::Unavailable {
                retry_after: OUTAGE,
            }),
        }
    }
}

/// Whether the product deletes its rows with the unit of work or, as a planted bug, right away.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProductDelete {
    InUnitOfWork,
    RightAway,
}

/// Where the product's erasure stops.
#[derive(Clone, Debug, PartialEq, Eq)]
enum ProductStage {
    Locked,
    Deleted(BTreeSet<i64>),
}

struct GatedProduct {
    rows: Rows,
    gate: Gate<ProductStage, ()>,
    delete: ProductDelete,
}

impl ProductErasure<MemoryUnitOfWork> for GatedProduct {
    async fn erase(&self, work: &mut MemoryUnitOfWork, _subject: &str) -> Result<(), sqlx::Error> {
        self.gate.pass(ProductStage::Locked).await;
        let seen = self.rows.lock().clone();
        let (rows, deleted) = (self.rows.clone(), seen.clone());
        let delete = move || rows.lock().retain(|row| !deleted.contains(row));
        match self.delete {
            ProductDelete::InUnitOfWork => work.on_commit(delete),
            ProductDelete::RightAway => delete(),
        }
        self.gate.pass(ProductStage::Deleted(seen)).await;
        Ok(())
    }
}

/// What an erase request waits for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EraseStage {
    /// The key's or the subject's lock.
    Lock,
    /// The product's delete, under the subject lock.
    Product,
    /// The commit, after the product deleted these rows.
    Commit(BTreeSet<i64>),
    /// The identity provider, after the commit.
    Provider,
}

/// One erase request on the production service.
pub struct Erase {
    pub key: usize,
    pub authenticated_at: Timestamp,
    product: Gate<ProductStage, ()>,
    provider: Gate<(), Reply>,
    run: Process<Result<ErasureOutcome, ErasureError>>,
}

impl Erase {
    pub fn start(
        store: &Store,
        rows: &Rows,
        delete: ProductDelete,
        key: usize,
        authenticated_at: Timestamp,
    ) -> Result<Self, ErasureError> {
        let (product, provider) = (Gate::new(), Gate::new());
        let retention = IdentityRetention::Delete {
            deleter: Provider(provider.clone()),
            provider_id: PROVIDER.into(),
            inline_timeout: INLINE_TIMEOUT,
            max_attempts: MAX_ATTEMPTS,
        };
        let service: MemoryErasureService<Provider, SimClock> =
            ErasureService::new(store.clone(), retention)?;
        let erasure = GatedProduct {
            rows: rows.clone(),
            gate: product.clone(),
            delete,
        };
        let run = process(async move {
            service
                .erase(
                    SUBJECT,
                    Some(authenticated_at),
                    &idempotency_key(key),
                    &erasure,
                )
                .await
        });
        Ok(Self {
            key,
            authenticated_at,
            product,
            provider,
            run,
        })
    }

    pub fn stage(&self) -> EraseStage {
        match self.product.arrival() {
            Some(ProductStage::Locked) => EraseStage::Product,
            Some(ProductStage::Deleted(rows)) => EraseStage::Commit(rows),
            None if self.provider.arrival().is_some() => EraseStage::Provider,
            None => EraseStage::Lock,
        }
    }

    pub fn holds_lock(&self) -> bool {
        matches!(self.stage(), EraseStage::Product | EraseStage::Commit(_))
    }

    /// Lets the product go on to its next stop.
    pub fn pass_product(&self) {
        self.product.open(());
    }

    pub fn answer(&self, reply: Reply) {
        self.provider.open(reply);
    }

    pub fn poll(&mut self) -> Option<Result<ErasureOutcome, ErasureError>> {
        poll(&mut self.run)
    }
}

/// Whether a product write checks the session fence or, as a planted bug, skips it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteGuard {
    Guarded,
    Skipped,
}

/// A product write that checks the session fence under the subject lock.
pub struct GuardedWrite {
    pub tag: i64,
    pub authenticated_at: Timestamp,
    run: Process<Result<(), ErasureError>>,
}

impl GuardedWrite {
    pub fn start(
        store: &Store,
        rows: &Rows,
        guard: WriteGuard,
        tag: i64,
        authenticated_at: Timestamp,
    ) -> Self {
        let (store, rows) = (store.clone(), rows.clone());
        let run = process(async move {
            let mut work = store.begin().await?;
            if guard == WriteGuard::Guarded {
                store
                    .guard(&mut work, SUBJECT, Some(authenticated_at))
                    .await?;
            }
            work.on_commit(move || {
                rows.lock().insert(tag);
            });
            store.commit(work).await
        });
        Self {
            tag,
            authenticated_at,
            run,
        }
    }

    pub fn poll(&mut self) -> Option<Result<(), ErasureError>> {
        poll(&mut self.run)
    }
}

/// One claimed identity job in the production handler.
pub struct Attempt {
    pub lease: JobLease,
    pub stalled: bool,
    provider: Gate<(), Reply>,
    run: Process<Result<(), JobError>>,
}

impl Attempt {
    pub fn start(store: &Store, job: ClaimedJob, worker: &str, stalled: bool) -> Self {
        let provider = Gate::new();
        let handler = IdentityDeletionHandler::new(
            store.clone(),
            PROVIDER.into(),
            Provider(provider.clone()),
        );
        let lease = JobLease::new(job.id, worker, job.attempts);
        let cancellation = JobCancellation::detached(lease.clone());
        let run = process(async move { handler.handle(&job, cancellation).await });
        Self {
            lease,
            stalled,
            provider,
            run,
        }
    }

    pub fn at_provider(&self) -> bool {
        self.provider.arrival().is_some()
    }

    pub fn answer(&self, reply: Reply) {
        self.provider.open(reply);
    }

    pub fn poll(&mut self) -> Option<Result<(), JobError>> {
        poll(&mut self.run)
    }
}
