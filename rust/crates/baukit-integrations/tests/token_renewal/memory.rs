//! The faults a renewal has to survive, without a database and with a paused clock.

use std::{
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};

use baukit_credential_vault::{
    CredentialSecrets, CredentialVault as _, CredentialVaultError, MemoryCredentialVault,
};
use baukit_integrations::{
    ConnectionHealth,
    token_renewal::{
        ClaimOutcome, InMemoryRenewalStore, REFRESH_TOKEN, RenewalClaim, RenewalEnd, RenewalError,
        RenewalRequest, RenewalStore, RenewalStoreError, TokenRenewals,
    },
};
use metrics_util::debugging::{DebugValue, DebuggingRecorder};
use tokio::time::{advance, timeout};
use uuid::Uuid;

use crate::support::{
    ENDING, Fault, FaultyVault, HOUR, OWNER, Provider, SCOPE, TestResult, WriteFault, access, field,
};

type Renewals = TokenRenewals<MemoryCredentialVault, InMemoryRenewalStore, Provider>;

const LEASE: Duration = Duration::from_secs(3 * 60);

struct Connected {
    vault: MemoryCredentialVault,
    store: InMemoryRenewalStore,
    renewals: Renewals,
}

async fn connected(
    provider: &Provider,
    lifetime: Duration,
) -> Result<Connected, CredentialVaultError> {
    let vault = MemoryCredentialVault::new();
    let store = InMemoryRenewalStore::default();
    vault
        .store(OWNER, SCOPE, &expired_or(provider, lifetime))
        .await?;
    Ok(Connected {
        renewals: TokenRenewals::new(vault.clone(), store.clone(), provider.clone()),
        vault,
        store,
    })
}

/// Secrets that are due. A `lifetime` of zero makes the access token expired.
fn expired_or(provider: &Provider, lifetime: Duration) -> CredentialSecrets {
    let mut secrets = provider.connect(HOUR);
    let now = jiff::Timestamp::now();
    let end = now + jiff::SignedDuration::try_from(lifetime).expect("a short time");
    for (name, time) in [("access_expires_at", end), ("access_renew_at", now)] {
        secrets.insert(name, time.to_string()).expect("a time");
    }
    secrets
}

#[tokio::test(start_paused = true)]
async fn a_dropped_handler_does_not_lose_the_new_token() -> TestResult {
    let provider = Provider::closed();
    let Connected {
        vault, renewals, ..
    } = connected(&provider, Duration::ZERO).await?;

    tokio::select! {
        _ = renewals.current(OWNER, SCOPE) => panic!("the provider has not answered"),
        () = provider.has_requests(1) => {}
    }
    let pending = tokio::spawn(renewals.pending().stored());
    tokio::task::yield_now().await;
    assert!(!pending.is_finished(), "the shutdown has to wait");
    provider.open();
    pending.await?;

    let stored = vault.load(OWNER, SCOPE).await?;
    assert_eq!(access(&stored), "a2");
    assert!(provider.accepts(&stored));
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn no_renewal_starts_after_the_shutdown_began() -> TestResult {
    let provider = Provider::new();
    let connected = connected(&provider, Duration::ZERO).await?;
    connected.renewals.pending().stored().await;

    let result = connected.renewals.current(OWNER, SCOPE).await;

    assert!(matches!(result, Err(RenewalError::ShuttingDown)));
    assert_eq!(provider.requests(), 0);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_database_that_refuses_writes_costs_no_second_request() -> TestResult {
    for faults in [
        vec![WriteFault::Refused; 5],
        vec![WriteFault::AnswerLost],
        vec![WriteFault::Refused, WriteFault::AnswerLost],
    ] {
        let provider = Provider::new();
        let connected = connected(&provider, Duration::ZERO).await?;
        let vault = FaultyVault::new(connected.vault, faults);
        let renewals = TokenRenewals::new(vault.clone(), connected.store, provider.clone());

        let secrets = renewals.current(OWNER, SCOPE).await?;

        assert_eq!(vault.faults_left(), 0);
        assert_eq!(provider.requests(), 1);
        assert!(provider.accepts(&secrets));
        assert!(vault.load(OWNER, SCOPE).await? == secrets);
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_database_that_stays_away_ends_the_renewal_before_its_lease() -> TestResult {
    let provider = Provider::new();
    let connected = connected(&provider, Duration::ZERO).await?;
    let vault = FaultyVault::new(connected.vault, vec![WriteFault::Refused; 10_000]);
    let renewals = TokenRenewals::new(vault, connected.store, provider.clone());

    let result = timeout(LEASE, renewals.current(OWNER, SCOPE)).await?;

    assert!(matches!(result, Err(RenewalError::TryLater { .. })));
    assert_eq!(provider.requests(), 1);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_disconnect_wins_over_a_running_renewal() -> TestResult {
    let provider = Provider::closed();
    let Connected {
        vault, renewals, ..
    } = connected(&provider, Duration::ZERO).await?;

    let running = tokio::spawn({
        let renewals = renewals.clone();
        async move { renewals.current(OWNER, SCOPE).await }
    });
    provider.has_requests(1).await;
    renewals.disconnect(OWNER, SCOPE).await?;
    provider.open();

    assert!(matches!(running.await?, Err(RenewalError::Disconnected)));
    assert!(matches!(
        vault.load(OWNER, SCOPE).await,
        Err(CredentialVaultError::NotFound)
    ));
    renewals.disconnect(OWNER, SCOPE).await?;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_new_connection_wins_over_a_running_renewal() -> TestResult {
    let provider = Provider::new();
    let connected = connected(&provider, Duration::ZERO).await?;
    let vault = FaultyVault::new(connected.vault.clone(), [WriteFault::Refused]);
    let renewals = TokenRenewals::new(vault.clone(), connected.store, provider.clone());

    let running = tokio::spawn(async move { renewals.current(OWNER, SCOPE).await });
    while vault.faults_left() > 0 {
        tokio::task::yield_now().await;
    }
    let connected_again = provider.connect(HOUR);
    connected
        .vault
        .store(OWNER, SCOPE, &connected_again)
        .await?;

    assert!(running.await?? == connected_again);
    assert!(connected.vault.load(OWNER, SCOPE).await? == connected_again);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_refusal_of_replaced_tokens_does_not_reach_the_owner() -> TestResult {
    let provider = Provider::closed();
    let Connected {
        vault, renewals, ..
    } = connected(&provider, Duration::ZERO).await?;

    let running = tokio::spawn(async move { renewals.current(OWNER, SCOPE).await });
    provider.has_requests(1).await;
    let connected_again = provider.connect(HOUR);
    vault.store(OWNER, SCOPE, &connected_again).await?;
    provider.open();

    assert!(running.await?? == connected_again);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn many_callers_on_two_instances_send_one_request() -> TestResult {
    let provider = Provider::closed();
    let Connected {
        vault,
        store,
        renewals,
    } = connected(&provider, Duration::ZERO).await?;
    let other = TokenRenewals::new(vault, store, provider.clone());

    let mut callers = tokio::task::JoinSet::new();
    for caller in 0..10 {
        let renewals = if caller % 2 == 0 { &renewals } else { &other }.clone();
        callers.spawn(async move { renewals.current(OWNER, SCOPE).await });
    }
    provider.has_requests(1).await;
    advance(Duration::from_secs(1)).await;
    provider.open();

    for result in callers.join_all().await {
        assert_eq!(access(&result?), "a2");
    }
    assert_eq!(provider.asked(), ["r1"]);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_killed_process_ends_in_connect_again_and_no_endless_retry() -> TestResult {
    let provider = Provider::failing([Fault::Killed]);
    let Connected {
        vault,
        store,
        renewals,
    } = connected(&provider, Duration::ZERO).await?;
    assert!(renewals.current(OWNER, SCOPE).await.is_err());

    let restarted = TokenRenewals::new(vault.clone(), store, provider.clone());
    let early = restarted.current(OWNER, SCOPE).await;
    assert!(matches!(early, Err(RenewalError::InProgress)));
    assert_eq!(provider.requests(), 1);

    advance(LEASE).await;
    for _ in 0..3 {
        let error = restarted.current(OWNER, SCOPE).await.err();
        let error = error.expect("the token is lost");
        assert_eq!(error.health(), ConnectionHealth::NeedsReconnect);
        advance(HOUR).await;
    }
    assert_eq!(provider.asked(), ["r1", "r1"]);

    vault.store(OWNER, SCOPE, &provider.connect(HOUR)).await?;
    let secrets = restarted.current(OWNER, SCOPE).await?;
    let renewed = restarted.renew_refused(OWNER, SCOPE, &secrets).await?;
    assert!(provider.accepts(&renewed));
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_request_that_failed_for_now_is_repeated_after_a_growing_pause() -> TestResult {
    let provider = Provider::failing([Fault::Unreached; 9]);
    let Connected {
        vault,
        store,
        mut renewals,
    } = connected(&provider, Duration::ZERO).await?;

    for (request, pause) in [30, 60, 120, 240, 480, 960, 1920, 3600, 3600]
        .into_iter()
        .enumerate()
    {
        let pause = Duration::from_secs(pause);
        let asked = renewals.current(OWNER, SCOPE).await;
        assert!(
            matches!(asked, Err(RenewalError::TryLater { retry_after }) if retry_after == pause)
        );
        renewals = TokenRenewals::new(vault.clone(), store.clone(), provider.clone());
        advance(pause - Duration::from_secs(1)).await;
        let early = renewals.current(OWNER, SCOPE).await;
        assert!(matches!(early, Err(RenewalError::TryLater { .. })));
        assert_eq!(provider.requests(), request + 1);
        advance(Duration::from_secs(1)).await;
    }
    assert!(provider.accepts(&renewals.current(OWNER, SCOPE).await?));
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn an_answer_that_is_lost_or_unreadable_ends_in_connect_again() -> TestResult {
    for fault in [Fault::Lost, Fault::Unreadable] {
        let provider = Provider::failing([fault]);
        let connected = connected(&provider, Duration::ZERO).await?;

        let first = connected.renewals.current(OWNER, SCOPE).await;
        assert!(matches!(first, Err(RenewalError::TryLater { .. })));
        advance(Duration::from_secs(30)).await;
        let second = connected.renewals.current(OWNER, SCOPE).await;

        assert!(matches!(second, Err(RenewalError::NeedsReconnect)));
        assert!(provider.is_revoked());
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_provider_that_never_answers_is_given_up() -> TestResult {
    let provider = Provider::closed();
    let connected = connected(&provider, Duration::ZERO).await?;

    let result = timeout(LEASE, connected.renewals.current(OWNER, SCOPE)).await?;

    assert!(matches!(result, Err(RenewalError::TryLater { .. })));
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_token_that_is_still_valid_covers_a_provider_that_is_away() -> TestResult {
    let provider = Provider::failing([Fault::Unreached]);
    let connected = connected(&provider, ENDING).await?;

    let secrets = connected.renewals.current(OWNER, SCOPE).await?;

    assert_eq!(access(&secrets), "a1");
    assert_eq!(provider.requests(), 1);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn an_answer_without_a_refresh_token_keeps_the_old_one_and_other_fields() -> TestResult {
    let provider = Provider::keeping_its_refresh_token();
    let Connected {
        vault, renewals, ..
    } = connected(&provider, Duration::ZERO).await?;
    let secrets = expired_or(&provider, Duration::ZERO).with("account", "42")?;
    vault.store(OWNER, SCOPE, &secrets).await?;

    let renewed = renewals.current(OWNER, SCOPE).await?;

    assert_eq!(access(&renewed), "again");
    assert_eq!(field(&renewed, REFRESH_TOKEN), "r2");
    assert_eq!(field(&renewed, "account"), "42");
    assert!(vault.load(OWNER, SCOPE).await? == renewed);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_key_rotation_during_the_renewal_does_not_stop_the_store() -> TestResult {
    let provider = Provider::closed();
    let Connected {
        vault, renewals, ..
    } = connected(&provider, Duration::ZERO).await?;

    let running = tokio::spawn(async move { renewals.current(OWNER, SCOPE).await });
    provider.has_requests(1).await;
    vault.reseal();
    provider.open();

    let secrets = running.await??;
    assert!(provider.accepts(&secrets));
    assert!(vault.load(OWNER, SCOPE).await? == secrets);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_row_without_a_version_is_renewed() -> TestResult {
    let provider = Provider::new();
    let connected = connected(&provider, Duration::ZERO).await?;
    let secrets = expired_or(&provider, Duration::ZERO);
    connected.vault.insert_unversioned(OWNER, SCOPE, secrets);

    let renewed = connected.renewals.current(OWNER, SCOPE).await?;

    assert!(provider.accepts(&renewed));
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn tokens_under_other_field_names_need_a_new_connection_and_cost_no_request() -> TestResult {
    let provider = Provider::new();
    let connected = connected(&provider, Duration::ZERO).await?;
    let secrets = CredentialSecrets::new()
        .with("token", "a1")?
        .with("refresh", "r1")?;
    connected.vault.store(OWNER, SCOPE, &secrets).await?;

    let found = connected.renewals.current(OWNER, SCOPE).await?;
    let refused = connected.renewals.renew_refused(OWNER, SCOPE, &found).await;

    assert!(found == secrets);
    assert!(matches!(refused, Err(RenewalError::NeedsReconnect)));
    assert_eq!(provider.requests(), 0);
    assert!(connected.vault.load(OWNER, SCOPE).await? == secrets);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_refused_access_token_that_was_renewed_meanwhile_costs_no_request() -> TestResult {
    let provider = Provider::new();
    let connected = connected(&provider, Duration::ZERO).await?;
    let old = connected.vault.load(OWNER, SCOPE).await?;
    let new = connected.renewals.current(OWNER, SCOPE).await?;

    let found = connected.renewals.renew_refused(OWNER, SCOPE, &old).await?;

    assert!(found == new);
    assert_eq!(provider.requests(), 1);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_disconnect_leaves_the_claim_of_a_running_renewal() -> TestResult {
    let provider = Provider::closed();
    let Connected {
        store, renewals, ..
    } = connected(&provider, Duration::ZERO).await?;
    let running = tokio::spawn({
        let renewals = renewals.clone();
        async move { renewals.current(OWNER, SCOPE).await }
    });
    provider.has_requests(1).await;

    renewals.disconnect(OWNER, SCOPE).await?;

    let other = RenewalClaim {
        owner_id: OWNER,
        scope_id: SCOPE,
        claim_id: Uuid::from_u128(9),
    };
    assert_eq!(store.claim(&other, LEASE).await?, ClaimOutcome::Busy);
    provider.open();
    assert!(running.await?.is_err());
    assert_eq!(
        store.claim(&other, LEASE).await?,
        ClaimOutcome::Claimed(None)
    );
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn an_operator_sees_how_each_request_ended() -> TestResult {
    let recorder = DebuggingRecorder::new();
    let snapshots = recorder.snapshotter();
    let _recorder = metrics::set_default_local_recorder(&recorder);
    let provider = Provider::failing([Fault::None, Fault::Unreached, Fault::Unreadable]);
    let connected = connected(&provider, Duration::ZERO).await?;
    let vault = FaultyVault::new(connected.vault.clone(), [WriteFault::AnswerLost]);
    let renewals = TokenRenewals::new(vault, connected.store, provider.clone());
    let mut secrets = connected.vault.load(OWNER, SCOPE).await?;
    for _ in 0..4 {
        if let Ok(renewed) = renewals.renew_refused(OWNER, SCOPE, &secrets).await {
            secrets = renewed;
        }
        advance(HOUR).await;
    }

    let mut outcomes = snapshots
        .snapshot()
        .into_vec()
        .into_iter()
        .filter(|(key, ..)| key.key().name() == "integration_token_renewals_total")
        .filter(|(.., value)| *value == DebugValue::Counter(1))
        .flat_map(|(key, ..)| {
            let labels = key.key().labels();
            labels
                .map(|label| label.value().to_owned())
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    outcomes.sort();
    assert_eq!(outcomes, ["refused", "renewed", "try_later", "unreadable"]);
    Ok(())
}

/// A store whose steps happen and lose their answer this many times.
struct Uncertain {
    inner: InMemoryRenewalStore,
    lost_claims: AtomicU32,
    lost_records: AtomicU32,
}

fn uncertain<T>(lost: &AtomicU32, result: T) -> Result<T, RenewalStoreError> {
    let left = lost.try_update(Ordering::Relaxed, Ordering::Relaxed, |left| {
        left.checked_sub(1)
    });
    match left {
        Ok(_) => Err(RenewalStoreError("the answer was lost".into())),
        Err(_) => Ok(result),
    }
}

impl RenewalStore for Uncertain {
    async fn claim(
        &self,
        claim: &RenewalClaim,
        lease: Duration,
    ) -> Result<ClaimOutcome, RenewalStoreError> {
        uncertain(&self.lost_claims, self.inner.claim(claim, lease).await?)
    }

    async fn record_request(
        &self,
        claim: &RenewalClaim,
        request: &RenewalRequest,
    ) -> Result<bool, RenewalStoreError> {
        uncertain(
            &self.lost_records,
            self.inner.record_request(claim, request).await?,
        )
    }

    async fn end(&self, claim: &RenewalClaim, end: RenewalEnd) -> Result<(), RenewalStoreError> {
        self.inner.end(claim, end).await
    }

    async fn forget(&self, owner_id: Uuid, scope_id: Uuid) -> Result<(), RenewalStoreError> {
        self.inner.forget(owner_id, scope_id).await
    }
}

#[tokio::test(start_paused = true)]
async fn an_uncertain_claim_is_confirmed_before_the_request() -> TestResult {
    for (claims, records, requests) in [(1, 0, 1), (0, 1, 1), (2, 2, 1), (100, 0, 0), (0, 100, 0)] {
        let provider = Provider::new();
        let connected = connected(&provider, Duration::ZERO).await?;
        let store = Uncertain {
            inner: connected.store,
            lost_claims: AtomicU32::new(claims),
            lost_records: AtomicU32::new(records),
        };
        let renewals = TokenRenewals::new(connected.vault, store, provider.clone());

        let result = renewals.current(OWNER, SCOPE).await;

        assert_eq!(result.is_ok(), requests == 1, "{claims} {records}");
        assert_eq!(provider.requests(), requests, "{claims} {records}");
    }
    Ok(())
}
