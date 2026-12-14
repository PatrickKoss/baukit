#![cfg(test)]
#[path = "support/postgres_database.rs"]
mod postgres_database;

use std::{collections::BTreeSet, error::Error, future::Future, time::Duration};

use baukit_audit::NoAuditEvents;
use baukit_erasure::{
    ErasureAudit, ErasureError, ErasureOutcome, ErasureService, ErasureStore, IdentityRetention,
    NoAccountDeleter, ProductErasure, test_support::started_memory_store,
};
use baukit_jobs::MemoryJobStore;
use tokio::sync::Barrier;

const ROUNDS: usize = 20;
const BLOCKED: Duration = Duration::from_millis(300);
const DEADLOCK: Duration = Duration::from_secs(10);

/// One account with two logins. Every erasure waits until both know each other's subject.
struct LinkedLogins {
    subjects: [String; 2],
    both_named: Barrier,
}

impl LinkedLogins {
    fn of_round(round: usize) -> Self {
        Self {
            subjects: [format!("login-a-{round}"), format!("login-b-{round}")],
            both_named: Barrier::new(2),
        }
    }
}

impl<U: Send> ProductErasure<U> for LinkedLogins {
    async fn erase(&self, _work: &mut U, _subject: &str) -> Result<(), sqlx::Error> {
        Ok(())
    }

    async fn further_subjects(
        &self,
        _work: &mut U,
        _subject: &str,
    ) -> Result<Vec<String>, sqlx::Error> {
        // The winner also asks under its locks, when the other erasure waits for them.
        let _ = tokio::time::timeout(Duration::from_millis(50), self.both_named.wait()).await;
        Ok(self.subjects.to_vec())
    }
}

/// Names one more login on every call, as if each was linked just before the locks.
struct GrowingLogins(std::sync::Mutex<Vec<String>>);

impl<U: Send> ProductErasure<U> for GrowingLogins {
    async fn erase(&self, _work: &mut U, _subject: &str) -> Result<(), sqlx::Error> {
        Ok(())
    }

    async fn further_subjects(
        &self,
        _work: &mut U,
        _subject: &str,
    ) -> Result<Vec<String>, sqlx::Error> {
        let mut logins = self.0.lock().expect("logins");
        let next = format!("linked-{}", logins.len());
        logins.push(next);
        Ok(logins.clone())
    }
}

fn service<S: ErasureStore>(
    store: S,
) -> Result<ErasureService<NoAccountDeleter, NoAuditEvents, S>, ErasureError> {
    ErasureService::new(store, IdentityRetention::Retain)
}

async fn in_time<T>(
    erasure: impl Future<Output = Result<T, ErasureError>>,
) -> Result<Result<T, ErasureError>, tokio::time::error::Elapsed> {
    tokio::time::timeout(DEADLOCK, erasure).await
}

/// Exactly one erasure wins, and its fence rejects the session behind the other one.
async fn check_mutual_erasures<S>(store: S) -> Result<(), Box<dyn Error>>
where
    S: ErasureStore,
    NoAuditEvents: ErasureAudit<S::UnitOfWork>,
{
    let service = service(store)?;
    for round in 0..ROUNDS {
        let logins = LinkedLogins::of_round(round);
        let [first, second] = &logins.subjects;
        let first_key = format!("mutual-erasure-a-{round:04}");
        let second_key = format!("mutual-erasure-b-{round:04}");
        let (first_result, second_result) = tokio::join!(
            in_time(service.erase(first, None, &first_key, &logins)),
            in_time(service.erase(second, None, &second_key, &logins)),
        );
        let results: BTreeSet<String> = [first_result?, second_result?]
            .into_iter()
            .map(outcome_name)
            .collect();
        assert_eq!(
            results,
            BTreeSet::from(["Completed".to_owned(), "profile erased".to_owned()]),
            "round {round}"
        );
        for subject in &logins.subjects {
            assert!(service.store().is_fenced(subject, None).await?, "{subject}");
        }
        assert!(!service.store().is_fenced("another-account", None).await?);
    }
    Ok(())
}

/// Both erasures take the two locks in the same order: while a transaction holds the first
/// login, both hold the second one or neither does.
async fn check_one_lock_order<S>(store: S) -> Result<(), Box<dyn Error>>
where
    S: ErasureStore,
    NoAuditEvents: ErasureAudit<S::UnitOfWork>,
{
    let service = service(store)?;
    let logins = LinkedLogins::of_round(0);
    let [first, second] = &logins.subjects;
    let mut second_is_held = Vec::new();
    for erased in [first, second] {
        let mut holder = service.store().begin().await?;
        service.store().lock_subjects(&mut holder, &[first]).await?;
        let erasure = service.erase(erased, None, "one-lock-order-key-01", &logins);
        let probe = async {
            tokio::time::sleep(BLOCKED).await;
            let wanted = [second.as_str()];
            let mut prober = service.store().begin().await?;
            let lock = service.store().lock_subjects(&mut prober, &wanted);
            Ok::<_, ErasureError>(tokio::time::timeout(BLOCKED, lock).await.is_err())
        };
        tokio::select! {
            finished = erasure => return Err(format!("ran past the lock: {finished:?}").into()),
            held = probe => second_is_held.push(held?),
        }
        drop(holder);
    }
    assert_eq!(second_is_held.first(), second_is_held.last());
    Ok(())
}

async fn check_a_late_link<S>(store: S) -> Result<(), Box<dyn Error>>
where
    S: ErasureStore,
    NoAuditEvents: ErasureAudit<S::UnitOfWork>,
{
    let service = service(store)?;
    let logins = GrowingLogins(std::sync::Mutex::default());
    let refused = service
        .erase("growing", None, "late-link-key-0001", &logins)
        .await;
    assert!(
        matches!(refused, Err(ErasureError::SubjectsChanged)),
        "{refused:?}"
    );
    assert!(!service.store().is_fenced("growing", None).await?);
    assert!(!service.store().is_fenced("linked-0", None).await?);
    Ok(())
}

async fn check_only_the_named_accounts_wait<S: ErasureStore>(
    store: S,
) -> Result<(), Box<dyn Error>> {
    let mut holder = store.begin().await?;
    store
        .lock_subjects(&mut holder, &["login-a", "login-b"])
        .await?;
    let mut other = store.begin().await?;
    in_time(store.lock_subjects(&mut other, &["another-account"])).await??;
    for held in ["login-a", "login-b"] {
        let mut waiting = store.begin().await?;
        let wanted = [held];
        let lock = store.lock_subjects(&mut waiting, &wanted);
        assert!(tokio::time::timeout(BLOCKED, lock).await.is_err(), "{held}");
    }
    Ok(())
}

fn outcome_name(result: Result<ErasureOutcome, ErasureError>) -> String {
    match result {
        Ok(outcome) => format!("{:?}", outcome.status),
        Err(error) => error.to_string(),
    }
}

#[tokio::test]
async fn erasures_that_fence_each_other_run_one_after_the_other_in_memory()
-> Result<(), Box<dyn Error>> {
    check_mutual_erasures(started_memory_store(MemoryJobStore::new()).await?).await
}

#[tokio::test]
async fn every_erasure_takes_the_locks_of_two_logins_in_one_order_in_memory()
-> Result<(), Box<dyn Error>> {
    check_one_lock_order(started_memory_store(MemoryJobStore::new()).await?).await
}

#[tokio::test]
async fn a_login_linked_before_the_locks_rolls_the_erasure_back_in_memory()
-> Result<(), Box<dyn Error>> {
    check_a_late_link(started_memory_store(MemoryJobStore::new()).await?).await
}

#[tokio::test]
async fn locked_accounts_hold_back_no_other_account_in_memory() -> Result<(), Box<dyn Error>> {
    check_only_the_named_accounts_wait(started_memory_store(MemoryJobStore::new()).await?).await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn erasures_that_fence_each_other_run_one_after_the_other() -> Result<(), Box<dyn Error>> {
    let (_container, _pool, store) = postgres_database::database().await?;
    check_mutual_erasures(store).await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn every_erasure_takes_the_locks_of_two_logins_in_one_order() -> Result<(), Box<dyn Error>> {
    let (_container, _pool, store) = postgres_database::database().await?;
    check_one_lock_order(store).await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_login_linked_before_the_locks_rolls_the_erasure_back() -> Result<(), Box<dyn Error>> {
    let (_container, _pool, store) = postgres_database::database().await?;
    check_a_late_link(store).await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn locked_accounts_hold_back_no_other_account() -> Result<(), Box<dyn Error>> {
    let (_container, _pool, store) = postgres_database::database().await?;
    check_only_the_named_accounts_wait(store).await
}

/// The product runs the transaction itself, as an operator erasure does.
#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_product_fences_several_subjects_in_its_own_transaction() -> Result<(), Box<dyn Error>> {
    let (_container, pool, store) = postgres_database::database().await?;
    let mut transaction = pool.begin().await?;
    store
        .lock_subjects(&mut transaction, &["login-b", "login-a"])
        .await?;
    for subject in ["login-b", "login-a"] {
        store.fence_subject(&mut transaction, subject).await?;
    }
    assert!(!store.is_fenced("login-a", None).await?);
    transaction.commit().await?;
    for subject in ["login-a", "login-b"] {
        assert!(store.is_fenced(subject, None).await?);
        let later = jiff::Timestamp::now() + jiff::SignedDuration::from_mins(1);
        assert!(!store.is_fenced(subject, Some(later)).await?);
    }
    Ok(())
}
