use std::{error::Error, sync::Arc, time::Duration};

use axum::Router;
use baukit_audit::{Actor, AuditEvent, AuditEvents, Code, TenantId, append_in_transaction};
use baukit_auth::browser_session::BrowserSessionRows;
use baukit_config::{Environment, LiveSecret, OpsConfig, Secret};
use baukit_credential_vault::managed::{
    KeyChange, KeyChangeLog, KeyRotation, ManagedKeyError, ManagedKeys, PassTime,
    PostgresKeyRingStep, PostgresKeyRingStore, RingName, RootKey, RotationSchedule, SealedRows,
};
use baukit_erasure::{ErasureHashKeys, ErasureHashRows};
use baukit_ops::keys_admin::{KeyRotationRequests, audited_rotate_keys_router};
use baukit_ratelimit::QuotaError;
use baukit_runtime::{RestartPolicy, ShutdownToken, TaskSupervisor};
use baukit_telemetry::tracing;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;

/// The ring whose data keys seal browser session tokens.
pub const BROWSER_SESSION_RING: &str = "browser_sessions";
/// Rotation requests one client IP may make per [`ROTATE_KEYS_PERIOD`] before the route answers 429.
pub const ROTATE_KEYS_REQUESTS_PER_PERIOD: u64 = 10;
/// Refill period of the rotation route's IP quota.
pub const ROTATE_KEYS_PERIOD: Duration = Duration::from_secs(60);

const SESSION_LOOPS: LoopNames = LoopNames {
    rotation: "browser_session_key_rotation",
    refresh: "browser_session_key_refresh",
};
const ERASURE_LOOPS: LoopNames = LoopNames {
    rotation: "erasure_hash_key_rotation",
    refresh: "erasure_hash_key_refresh",
};
const LOOP_RESTARTS: usize = 3;
const LOCAL_ROOT_KEY: &str = "bG9jYWwtZGF0YS1rZXktcm9vdC1ub3QtZm9yLXByb2Q=";

/// The root key that wraps the data keys in PostgreSQL.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct DataKeySettings {
    /// 32 random bytes as base64. Required outside local development.
    #[serde(skip_serializing)]
    pub root_key: Option<LiveSecret>,
    /// The root key before the current one. Keep it until the oldest backup it wraps has expired.
    #[serde(skip_serializing)]
    pub previous_root_key: Option<LiveSecret>,
}

impl DataKeySettings {
    fn root(&self, environment: Environment) -> Result<RootKey, Box<dyn Error>> {
        match (&self.root_key, &self.previous_root_key) {
            (Some(current), Some(previous)) => {
                Ok(RootKey::with_previous(current.clone(), previous.clone())?)
            }
            (Some(current), None) => Ok(RootKey::new(current.clone())),
            (None, None) if environment == Environment::Local => Ok(RootKey::new(
                LiveSecret::fixed(Secret::new(LOCAL_ROOT_KEY.to_owned())),
            )),
            (None, _) => {
                Err("data_keys.root_key must be configured outside local development".into())
            }
        }
    }
}

/// The data keys that seal browser session tokens. Clones share one cache.
pub type BrowserSessionKeys = ManagedKeys<PostgresKeyRingStore>;

/// Writes one audit entry per state change of a data key, in the transaction of the change.
pub struct AuditedKeyChanges {
    tenant: TenantId,
}

impl KeyChangeLog<PostgresKeyRingStep> for AuditedKeyChanges {
    async fn record(
        &self,
        step: &mut PostgresKeyRingStep,
        change: &KeyChange,
    ) -> Result<(), ManagedKeyError> {
        let code = |value: &str| Code::new(value).map_err(storage);
        let event = AuditEvent::AdminAction {
            actor: Actor::System,
            action: code(&format!("data_key_{}", change.kind.as_str()))?,
            target: Some(code(&format!(
                "{}:{}",
                change.ring.as_str(),
                change.version
            ))?),
        };
        append_in_transaction(step.connection(), &self.tenant, &event, change.at)
            .await
            .map_err(storage)?;
        Ok(())
    }
}

fn storage(error: baukit_audit::AuditError) -> ManagedKeyError {
    ManagedKeyError::Storage(Box::new(error))
}

type Rotation<R> = KeyRotation<PostgresKeyRingStore, R, AuditedKeyChanges>;

#[derive(Clone, Copy)]
struct LoopNames {
    rotation: &'static str,
    refresh: &'static str,
}

/// The rings of this process and the loops that keep them current.
pub struct DataKeys {
    rings: PostgresKeyRingStore,
    browser_sessions: BrowserSessionKeys,
    session_rotation: Arc<Rotation<BrowserSessionRows>>,
    erasure_hashes: ErasureHashKeys,
    erasure_rotation: Arc<Rotation<ErasureHashRows>>,
}

impl DataKeys {
    /// Opens the rings, and creates the first key of each when the database has none.
    ///
    /// # Errors
    ///
    /// Returns an error when the root key is missing or does not open the stored keys, or when the
    /// database cannot be reached.
    pub async fn start(
        pool: PgPool,
        settings: &DataKeySettings,
        environment: Environment,
    ) -> Result<Self, Box<dyn Error>> {
        let rings = PostgresKeyRingStore::new(pool.clone());
        let browser_sessions = browser_session_keys(pool.clone(), settings, environment)?;
        let session_rotation = KeyRotation::new(
            browser_sessions.clone(),
            BrowserSessionRows,
            audited_key_changes()?,
            RotationSchedule::default(),
        )?;
        session_rotation.start(PassTime::StoreClock).await?;
        let erasure_hashes = erasure_hash_keys(pool, settings, environment)?;
        let erasure_rotation = erasure_hashes.rotation(audited_key_changes()?)?;
        erasure_rotation.start(PassTime::StoreClock).await?;
        Ok(Self {
            rings,
            browser_sessions,
            session_rotation: Arc::new(session_rotation),
            erasure_hashes,
            erasure_rotation: Arc::new(erasure_rotation),
        })
    }

    /// The keys the session routes seal with. The loops of [`Self::spawn`] refresh them.
    #[must_use]
    pub fn browser_sessions(&self) -> BrowserSessionKeys {
        self.browser_sessions.clone()
    }

    /// The keys that hash erased subjects and idempotency keys. They rotate only on request.
    #[must_use]
    pub fn erasure_hashes(&self) -> ErasureHashKeys {
        self.erasure_hashes.clone()
    }

    /// [`mount_rotate_keys_route`] for the rings of this process.
    ///
    /// # Errors
    ///
    /// Returns an error when the rotation quota is invalid.
    pub fn mount_rotation(
        &self,
        operations: Router,
        ops: &OpsConfig,
        audit: impl AuditEvents + Clone + 'static,
    ) -> Result<Router, QuotaError> {
        let token = ops.admin_token.as_ref();
        mount_rotate_keys_route(operations, self.rings.clone(), token, audit)
    }

    /// Runs the rotation and the cache refresh of each ring until shutdown. Any number of processes may run
    /// them, because each step locks the ring in PostgreSQL.
    pub fn spawn(&self, tasks: &mut TaskSupervisor, shutdown: &ShutdownToken) {
        spawn_loops(tasks, shutdown, SESSION_LOOPS, &self.session_rotation);
        spawn_loops(tasks, shutdown, ERASURE_LOOPS, &self.erasure_rotation);
    }
}

fn audited_key_changes() -> Result<AuditedKeyChanges, baukit_audit::AuditError> {
    Ok(AuditedKeyChanges {
        tenant: TenantId::new(crate::AUDIT_TENANT)?,
    })
}

fn spawn_loops<R>(
    tasks: &mut TaskSupervisor,
    shutdown: &ShutdownToken,
    names: LoopNames,
    rotation: &Arc<Rotation<R>>,
) where
    R: SealedRows<PostgresKeyRingStep> + Send + Sync + 'static,
{
    let LoopNames {
        rotation: rotation_loop,
        refresh: refresh_loop,
    } = names;
    let restart = RestartPolicy::Restart {
        max_restarts: LOOP_RESTARTS,
    };
    let (keys, token) = (Arc::clone(rotation), shutdown.child_token());
    tasks.spawn(rotation_loop, restart, move || {
        let (keys, token) = (Arc::clone(&keys), token.clone());
        async move { report(rotation_loop, keys.run(rotation_loop, &token).await) }
    });
    let (keys, token) = (Arc::clone(rotation), shutdown.child_token());
    tasks.spawn(refresh_loop, restart, move || {
        let (keys, token) = (Arc::clone(&keys), token.clone());
        async move { report(refresh_loop, keys.run_refresh(refresh_loop, &token).await) }
    });
}

fn report(name: &str, outcome: Result<(), baukit_runtime::LoopSpecError>) {
    if let Err(error) = outcome {
        tracing::error!(%error, name, message = "data key loop failed");
    }
}

/// The browser session ring without the loops of [`DataKeys`]. It reads the database on first use.
///
/// # Errors
///
/// Returns an error when the root key is missing outside local development.
pub fn browser_session_keys(
    pool: PgPool,
    settings: &DataKeySettings,
    environment: Environment,
) -> Result<BrowserSessionKeys, Box<dyn Error>> {
    Ok(ManagedKeys::new(
        PostgresKeyRingStore::new(pool),
        RingName::new(BROWSER_SESSION_RING)?,
        settings.root(environment)?,
    ))
}

/// The erasure hash ring without the loops of [`DataKeys`]. It has no key before [`DataKeys::start`].
///
/// # Errors
///
/// Returns an error when the root key is missing outside local development.
pub fn erasure_hash_keys(
    pool: PgPool,
    settings: &DataKeySettings,
    environment: Environment,
) -> Result<ErasureHashKeys, Box<dyn Error>> {
    Ok(ErasureHashKeys::new(pool, settings.root(environment)?)?)
}

/// Merges `POST /admin/keys/rotate` into `operations` only when `ops.admin_token` is configured.
///
/// The route sits behind its own in-memory IP limiter. It records each request as a
/// `config_changed` event in `audit` first; when that fails it answers 503 and requests nothing.
///
/// # Errors
///
/// Returns an error when the rotation quota is invalid.
pub fn mount_rotate_keys_route(
    operations: Router,
    rings: impl KeyRotationRequests,
    admin_token: Option<&LiveSecret>,
    audit: impl AuditEvents + Clone + 'static,
) -> Result<Router, QuotaError> {
    let Some(token) = admin_token else {
        return Ok(operations);
    };
    let limits = crate::operator_ip_limits(ROTATE_KEYS_REQUESTS_PER_PERIOD, ROTATE_KEYS_PERIOD)?;
    let route = audited_rotate_keys_router(rings, token.clone(), audit);
    Ok(operations.merge(crate::rate_limited(route, Some(&limits))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn live(value: &str) -> LiveSecret {
        LiveSecret::fixed(Secret::new(value.to_owned()))
    }

    #[test]
    fn only_local_development_runs_without_a_root_key() {
        let unset = DataKeySettings::default();
        assert!(unset.root(Environment::Local).is_ok());
        assert!(unset.root(Environment::Staging).is_err());
        let set = DataKeySettings {
            root_key: Some(live(LOCAL_ROOT_KEY)),
            ..DataKeySettings::default()
        };
        assert!(set.root(Environment::Staging).is_ok());
    }

    #[test]
    fn a_previous_root_key_needs_a_current_one() {
        let settings = DataKeySettings {
            previous_root_key: Some(live(LOCAL_ROOT_KEY)),
            ..DataKeySettings::default()
        };
        assert!(settings.root(Environment::Local).is_err());
    }
}
