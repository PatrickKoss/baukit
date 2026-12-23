//! The ProviderGrant trace test.
//!
//! Callers of two instances, disconnects, new connections, lost answers and killed processes meet in
//! a seeded random order. The ports around the real [`TokenRenewals`] write one line per protocol
//! step. With `BAUKIT_TRACE_DIR` set, every seed writes `ProviderGrant/<test>-<seed>.ndjson`, which
//! `models/trace-check.sh` checks against `ProviderGrantTrace.tla`.

use std::{collections::HashMap, sync::Arc, time::Duration};

use baukit_credential_vault::{
    CredentialSecrets, CredentialVault, CredentialVaultError, CredentialVersion,
    MemoryCredentialVault, Replacement, StoredCredentials, VersionedCredentialVault,
};
use baukit_integrations::token_renewal::{
    ClaimOutcome, InMemoryRenewalStore, ProviderTokens, REFRESH_TOKEN, RenewalClaim, RenewalEnd,
    RenewalFailure, RenewalRequest, RenewalStore, RenewalStoreError, TokenProvider, TokenRenewals,
};
use baukit_test::DifferentialRng;
use baukit_trace::{SelectedTraceSink, TraceRun, TraceSink as _, trace_event};
use tokio::{sync::Mutex, task::Id, time::sleep};
use uuid::Uuid;

use crate::support::{
    Fault, HOUR, KILLED, OWNER, Provider, SCOPE, TestResult, field, token_number,
};

const MODEL: &str = "ProviderGrant";
const OWNER_NODE: &str = "owner";
const SEEDS: u64 = 24;
const STEPS: usize = 60;

#[derive(Clone)]
struct Run {
    claim_id: Uuid,
    name: String,
    has_read: bool,
    has_asked: bool,
    has_stored: bool,
}

struct State {
    vault: MemoryCredentialVault,
    store: InMemoryRenewalStore,
    runs: HashMap<Id, Run>,
    named: usize,
    rng: DifferentialRng,
}

impl State {
    fn chance(&mut self, one_in: u64) -> bool {
        self.rng.below(one_in) == 0
    }

    async fn vault_token(&self) -> u32 {
        match self.vault.load(OWNER, SCOPE).await {
            Ok(secrets) => token_number(&field(&secrets, REFRESH_TOKEN)),
            Err(_) => 0,
        }
    }
}

/// The ports of the renewal. The lock makes a step and its line one unit.
#[derive(Clone)]
struct World {
    state: Arc<Mutex<State>>,
    provider: Provider,
    sink: Arc<SelectedTraceSink>,
}

impl World {
    async fn delay(&self) {
        let millis = self.state.lock().await.rng.below(400);
        sleep(Duration::from_millis(millis)).await;
    }

    /// Kills the run now and then: its task ends here, and its claim stays.
    async fn maybe_kill(&self, state: &mut State) {
        let Some(run) = tokio::task::try_id().and_then(|id| state.runs.get(&id).cloned()) else {
            return;
        };
        if state.chance(25) {
            trace_event!(*self.sink, model: MODEL, node: &run.name, event: "Kill",
                args: { run: run.name.as_str() }, state: {});
            panic!("{KILLED}");
        }
    }

    async fn connect(&self) -> TestResult {
        let state = self.state.lock().await;
        let secrets = self.provider.connect(Duration::from_secs(1));
        state.vault.store(OWNER, SCOPE, &secrets).await?;
        trace_event!(*self.sink, model: MODEL, node: OWNER_NODE, event: "Connect",
            args: {}, state: { vault: state.vault_token().await });
        Ok(())
    }
}

impl CredentialVault for World {
    async fn store(
        &self,
        owner_id: Uuid,
        scope_id: Uuid,
        secrets: &CredentialSecrets,
    ) -> Result<(), CredentialVaultError> {
        let state = self.state.lock().await;
        state.vault.store(owner_id, scope_id, secrets).await
    }

    async fn load(
        &self,
        owner_id: Uuid,
        scope_id: Uuid,
    ) -> Result<CredentialSecrets, CredentialVaultError> {
        self.state.lock().await.vault.load(owner_id, scope_id).await
    }

    async fn delete(&self, owner_id: Uuid, scope_id: Uuid) -> Result<(), CredentialVaultError> {
        let state = self.state.lock().await;
        state.vault.delete(owner_id, scope_id).await?;
        trace_event!(*self.sink, model: MODEL, node: OWNER_NODE, event: "Disconnect",
            args: {}, state: { vault: state.vault_token().await });
        Ok(())
    }
}

impl VersionedCredentialVault for World {
    async fn load_version(
        &self,
        owner_id: Uuid,
        scope_id: Uuid,
    ) -> Result<StoredCredentials, CredentialVaultError> {
        self.delay().await;
        let mut state = self.state.lock().await;
        self.maybe_kill(&mut state).await;
        let loaded = state.vault.load_version(owner_id, scope_id).await;
        let vault = state.vault_token().await;
        if let Some(run) = state.runs.get_mut(&tokio::task::id())
            && !run.has_read
        {
            run.has_read = true;
            trace_event!(*self.sink, model: MODEL, node: &run.name, event: "Read",
                args: { run: run.name.as_str() }, state: { vault: vault });
        }
        loaded
    }

    async fn replace_version(
        &self,
        owner_id: Uuid,
        scope_id: Uuid,
        version: CredentialVersion,
        secrets: &CredentialSecrets,
    ) -> Result<Replacement, CredentialVaultError> {
        self.delay().await;
        let mut state = self.state.lock().await;
        self.maybe_kill(&mut state).await;
        let away = || CredentialVaultError::Storage("the database is away".into());
        if state.chance(4) {
            return Err(away());
        }
        let replacement = state
            .vault
            .replace_version(owner_id, scope_id, version, secrets)
            .await?;
        let vault = state.vault_token().await;
        if let Some(run) = state.runs.get_mut(&tokio::task::id())
            && !run.has_stored
        {
            run.has_stored = true;
            trace_event!(*self.sink, model: MODEL, node: &run.name, event: "Store",
                args: { run: run.name.as_str() }, state: { vault: vault });
        }
        if state.chance(4) {
            return Err(away());
        }
        Ok(replacement)
    }
}

impl RenewalStore for World {
    async fn claim(
        &self,
        claim: &RenewalClaim,
        lease: Duration,
    ) -> Result<ClaimOutcome, RenewalStoreError> {
        self.delay().await;
        let mut state = self.state.lock().await;
        let outcome = state.store.claim(claim, lease).await?;
        let known = state
            .runs
            .values()
            .any(|run| run.claim_id == claim.claim_id);
        if !known && matches!(outcome, ClaimOutcome::Claimed(_)) {
            state.named += 1;
            let run = Run {
                claim_id: claim.claim_id,
                name: format!("w{}", state.named),
                has_read: false,
                has_asked: false,
                has_stored: false,
            };
            trace_event!(*self.sink, model: MODEL, node: &run.name, event: "Claim",
                args: { run: run.name.as_str() }, state: {});
            state.runs.insert(tokio::task::id(), run);
        }
        if state.chance(5) {
            return Err(RenewalStoreError("the answer was lost".into()));
        }
        Ok(outcome)
    }

    async fn record_request(
        &self,
        claim: &RenewalClaim,
        request: &RenewalRequest,
    ) -> Result<bool, RenewalStoreError> {
        self.delay().await;
        let mut state = self.state.lock().await;
        self.maybe_kill(&mut state).await;
        let recorded = state.store.record_request(claim, request).await?;
        if recorded && state.chance(5) {
            return Err(RenewalStoreError("the answer was lost".into()));
        }
        Ok(recorded)
    }

    async fn end(&self, claim: &RenewalClaim, end: RenewalEnd) -> Result<(), RenewalStoreError> {
        self.delay().await;
        let mut state = self.state.lock().await;
        self.maybe_kill(&mut state).await;
        state.store.end(claim, end).await?;
        if let Some(run) = state.runs.remove(&tokio::task::id()) {
            trace_event!(*self.sink, model: MODEL, node: &run.name, event: "End",
                args: { run: run.name.as_str() }, state: {});
        }
        Ok(())
    }

    async fn forget(&self, owner_id: Uuid, scope_id: Uuid) -> Result<(), RenewalStoreError> {
        let state = self.state.lock().await;
        state.store.forget(owner_id, scope_id).await
    }
}

impl TokenProvider for World {
    async fn renew(&self, refresh_token: &str) -> Result<ProviderTokens, RenewalFailure> {
        let fault = {
            let mut state = self.state.lock().await;
            let run = state.runs.get_mut(&tokio::task::id()).expect("a claim");
            assert!(!run.has_asked, "one claim sends one request");
            run.has_asked = true;
            trace_event!(*self.sink, model: MODEL, node: &run.name, event: "Ask",
                args: { run: run.name.as_str() }, state: {});
            [
                Fault::Unreached,
                Fault::Lost,
                Fault::Unreadable,
                Fault::None,
            ][state.rng.index(4)]
        };
        self.delay().await;
        let state = self.state.lock().await;
        self.provider.fail_next(fault);
        let result = self.provider.renew(refresh_token).await;
        let answer = match &result {
            Ok(_) => "granted",
            Err(RenewalFailure::Refused) => "refused",
            Err(RenewalFailure::TryLater { .. }) => "unreached",
            Err(_) => "granted_lost",
        };
        let run = state.runs.get(&tokio::task::id()).expect("a claim");
        trace_event!(*self.sink, model: MODEL, node: &run.name, event: "Answer",
            args: { run: run.name.as_str(), token: token_number(refresh_token), answer: answer },
            state: { live: self.provider.live() });
        result
    }
}

/// Connects, then lets callers, the owner and time act in a random order.
async fn walk(seed: u64) -> TestResult {
    let run = TraceRun::new("provider_grant", seed)?;
    let world = World {
        state: Arc::new(Mutex::new(State {
            vault: MemoryCredentialVault::new(),
            store: InMemoryRenewalStore::default(),
            runs: HashMap::new(),
            named: 0,
            rng: DifferentialRng::new(seed),
        })),
        provider: Provider::new(),
        sink: Arc::new(SelectedTraceSink::from_env(run)),
    };
    let first = world.provider.connect(HOUR);
    world.store(OWNER, SCOPE, &first).await?;
    let instances =
        [(); 2].map(|()| TokenRenewals::new(world.clone(), world.clone(), world.clone()));
    let mut callers = Vec::new();
    let mut steps = DifferentialRng::new(seed.wrapping_add(SEEDS));
    for _ in 0..STEPS {
        match steps.below(20) {
            0..=9 => {
                let renewals = instances[steps.index(2)].clone();
                let Ok(seen) = world.load(OWNER, SCOPE).await else {
                    world.connect().await?;
                    continue;
                };
                callers.push(tokio::spawn(async move {
                    renewals.renew_refused(OWNER, SCOPE, &seen).await.is_ok()
                }));
            }
            10 if !callers.is_empty() => callers.swap_remove(steps.index(callers.len())).abort(),
            11 => instances[0].disconnect(OWNER, SCOPE).await?,
            12 => world.connect().await?,
            13 => sleep(Duration::from_secs(1 + steps.below(300))).await,
            _ => sleep(Duration::from_millis(steps.below(1500))).await,
        }
    }
    for renewals in &instances {
        renewals.pending().stored().await;
    }
    sleep(HOUR).await;
    world.sink.finish().await?;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn provider_grant_trace_matches_the_model() -> TestResult {
    for seed in 0..SEEDS {
        walk(seed)
            .await
            .map_err(|error| format!("seed {seed}: {error}"))?;
    }
    Ok(())
}
