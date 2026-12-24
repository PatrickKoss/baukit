use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

use baukit_credential_vault::{
    CredentialSecrets, CredentialVault, CredentialVaultError, CredentialVersion, Replacement,
    StoredCredentials, VersionedCredentialVault,
};
use baukit_integrations::token_renewal::{
    ACCESS_TOKEN, ProviderTokens, REFRESH_TOKEN, RenewalFailure, TokenProvider,
};
use jiff::Timestamp;
use tokio::sync::{Semaphore, watch};
use uuid::Uuid;

pub type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

pub const OWNER: Uuid = Uuid::from_u128(1);
pub const SCOPE: Uuid = Uuid::from_u128(2);
/// Due and still valid.
pub const ENDING: Duration = Duration::from_secs(60);
pub const KILLED: &str = "the process dies here";
pub const HOUR: Duration = Duration::from_secs(60 * 60);

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Fault {
    #[default]
    None,
    Unreached,
    /// The provider used the token, and its answer does not arrive.
    Lost,
    /// The provider used the token, and its answer has no tokens.
    Unreadable,
    /// The provider used the token, and this process dies.
    Killed,
}

#[derive(Default)]
struct Grant {
    generation: u32,
    /// The generation of the last consent. An older token belongs to a grant that is gone.
    first: u32,
    revoked: bool,
    faults: VecDeque<Fault>,
    asked: Vec<String>,
    keeps_refresh_token: bool,
}

/// A provider with single-use refresh tokens and reuse detection.
#[derive(Clone)]
pub struct Provider {
    grant: Arc<Mutex<Grant>>,
    arrived: watch::Sender<usize>,
    gate: Arc<Semaphore>,
}

impl Provider {
    pub fn new() -> Self {
        Self {
            grant: Arc::default(),
            arrived: watch::Sender::new(0),
            gate: Arc::new(Semaphore::new(Semaphore::MAX_PERMITS)),
        }
    }

    pub fn failing(faults: impl IntoIterator<Item = Fault>) -> Self {
        let provider = Self::new();
        provider.grant().faults.extend(faults);
        provider
    }

    pub fn keeping_its_refresh_token() -> Self {
        let provider = Self::new();
        provider.grant().keeps_refresh_token = true;
        provider
    }

    /// Answers nothing until [`Self::open`].
    pub fn closed() -> Self {
        Self {
            gate: Arc::new(Semaphore::new(0)),
            ..Self::new()
        }
    }

    pub fn open(&self) {
        self.gate.add_permits(1000);
    }

    /// Waits until the provider has this many requests.
    pub async fn has_requests(&self, count: usize) {
        self.arrived
            .subscribe()
            .wait_for(|arrived| *arrived >= count)
            .await
            .expect("the provider keeps its sender");
    }

    pub fn requests(&self) -> usize {
        self.grant().asked.len()
    }

    pub fn asked(&self) -> Vec<String> {
        self.grant().asked.clone()
    }

    pub fn is_revoked(&self) -> bool {
        self.grant().revoked
    }

    /// The owner goes through the consent page again.
    pub fn connect(&self, lifetime: Duration) -> CredentialSecrets {
        let mut grant = self.grant();
        grant.generation += 1;
        grant.revoked = false;
        grant.first = grant.generation;
        let generation = grant.generation;
        tokens(generation)
            .with_lifetime(lifetime)
            .into_secrets(Timestamp::now())
            .expect("tokens")
    }

    /// Whether the provider takes the refresh token of `secrets`.
    pub fn accepts(&self, secrets: &CredentialSecrets) -> bool {
        let grant = self.grant();
        !grant.revoked && field(secrets, REFRESH_TOKEN) == format!("r{}", grant.generation)
    }

    /// The number of the token that the provider takes, 0 after it revoked the grant.
    #[cfg(feature = "trace-validation")]
    pub fn live(&self) -> u32 {
        let grant = self.grant();
        if grant.revoked { 0 } else { grant.generation }
    }

    #[cfg(feature = "trace-validation")]
    pub fn fail_next(&self, fault: Fault) {
        self.grant().faults.push_back(fault);
    }

    fn grant(&self) -> MutexGuard<'_, Grant> {
        self.grant.lock().expect("grant")
    }

    fn answer(&self, refresh_token: &str) -> Result<ProviderTokens, RenewalFailure> {
        let mut grant = self.grant();
        let fault = grant.faults.pop_front().unwrap_or_default();
        if fault == Fault::Unreached {
            return Err(RenewalFailure::TryLater { retry_after: None });
        }
        if grant.revoked || refresh_token != format!("r{}", grant.generation) {
            grant.revoked |= token_number(refresh_token) >= grant.first;
            return Err(RenewalFailure::Refused);
        }
        if grant.keeps_refresh_token {
            return Ok(ProviderTokens::new("again").with_lifetime(HOUR));
        }
        grant.generation += 1;
        match fault {
            Fault::Lost => Err(RenewalFailure::AnswerLost),
            Fault::Unreadable => Err(RenewalFailure::Unreadable),
            Fault::Killed => {
                drop(grant);
                panic!("{KILLED}")
            }
            Fault::None | Fault::Unreached => Ok(tokens(grant.generation).with_lifetime(HOUR)),
        }
    }
}

/// The number in a refresh token of this provider.
pub fn token_number(refresh_token: &str) -> u32 {
    refresh_token
        .strip_prefix('r')
        .and_then(|number| number.parse().ok())
        .expect("a token of this provider")
}

fn tokens(generation: u32) -> ProviderTokens {
    ProviderTokens::new(format!("a{generation}")).with_refresh_token(format!("r{generation}"))
}

impl TokenProvider for Provider {
    async fn renew(&self, refresh_token: &str) -> Result<ProviderTokens, RenewalFailure> {
        self.grant().asked.push(refresh_token.to_owned());
        self.arrived.send_modify(|arrived| *arrived += 1);
        let _permit = self.gate.acquire().await.expect("open gate");
        self.answer(refresh_token)
    }
}

pub fn field(secrets: &CredentialSecrets, name: &str) -> String {
    let value = secrets.get(name).unwrap_or_default();
    String::from_utf8(value.to_vec()).expect("text")
}

pub fn access(secrets: &CredentialSecrets) -> String {
    field(secrets, ACCESS_TOKEN)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WriteFault {
    Refused,
    /// The write happens and its answer does not arrive.
    AnswerLost,
}

/// A vault whose database fails the next replaces.
#[derive(Clone)]
pub struct FaultyVault<V> {
    pub inner: V,
    faults: Arc<Mutex<VecDeque<WriteFault>>>,
}

impl<V> FaultyVault<V> {
    pub fn new(inner: V, faults: impl IntoIterator<Item = WriteFault>) -> Self {
        Self {
            inner,
            faults: Arc::new(Mutex::new(faults.into_iter().collect())),
        }
    }

    pub fn faults_left(&self) -> usize {
        self.faults.lock().expect("faults").len()
    }

    async fn write<T>(
        &self,
        write: impl Future<Output = Result<T, CredentialVaultError>>,
    ) -> Result<T, CredentialVaultError> {
        let fault = self.faults.lock().expect("faults").pop_front();
        let away = || CredentialVaultError::Storage("the database is away".into());
        if fault == Some(WriteFault::Refused) {
            return Err(away());
        }
        let written = write.await;
        match fault {
            Some(WriteFault::AnswerLost) => Err(away()),
            _ => written,
        }
    }
}

impl<V: CredentialVault> CredentialVault for FaultyVault<V> {
    async fn store(
        &self,
        owner_id: Uuid,
        scope_id: Uuid,
        secrets: &CredentialSecrets,
    ) -> Result<(), CredentialVaultError> {
        self.write(self.inner.store(owner_id, scope_id, secrets))
            .await
    }

    async fn load(
        &self,
        owner_id: Uuid,
        scope_id: Uuid,
    ) -> Result<CredentialSecrets, CredentialVaultError> {
        self.inner.load(owner_id, scope_id).await
    }

    async fn delete(&self, owner_id: Uuid, scope_id: Uuid) -> Result<(), CredentialVaultError> {
        self.inner.delete(owner_id, scope_id).await
    }
}

impl<V: VersionedCredentialVault> VersionedCredentialVault for FaultyVault<V> {
    async fn load_version(
        &self,
        owner_id: Uuid,
        scope_id: Uuid,
    ) -> Result<StoredCredentials, CredentialVaultError> {
        self.inner.load_version(owner_id, scope_id).await
    }

    async fn replace_version(
        &self,
        owner_id: Uuid,
        scope_id: Uuid,
        version: CredentialVersion,
        secrets: &CredentialSecrets,
    ) -> Result<Replacement, CredentialVaultError> {
        self.write(
            self.inner
                .replace_version(owner_id, scope_id, version, secrets),
        )
        .await
    }
}
