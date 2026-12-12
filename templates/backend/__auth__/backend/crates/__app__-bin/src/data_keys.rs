use std::{error::Error, sync::Arc, time::Duration};

use axum::Router;
use baukit_audit::{Actor, AuditEvent, Code, TenantId, append_in_transaction};
use baukit_auth::browser_session::BrowserSessionRows;
use baukit_config::{Environment, LiveSecret, OpsConfig, Secret};
use baukit_credential_vault::managed::{
    KeyChange, KeyChangeLog, KeyRotation, ManagedKeyError, ManagedKeys, PassTime,
    PostgresKeyRingStep, PostgresKeyRingStore, RingName, RootKey, RotationSchedule,
};
use baukit_ops::keys_admin::{KeyRotationRequests, rotate_keys_router};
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

const ROTATION_LOOP: &str = "browser_session_key_rotation";
const REFRESH_LOOP: &str = "browser_session_key_refresh";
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

type BrowserSessionRotation =
    KeyRotation<PostgresKeyRingStore, BrowserSessionRows, AuditedKeyChanges>;

/// The ring of this process and the loops that keep it current.
pub struct DataKeys {
    rings: PostgresKeyRingStore,
    browser_sessions: BrowserSessionKeys,
    rotation: Arc<BrowserSessionRotation>,
}

impl DataKeys {
    /// Opens the ring, and creates its first key when the database has none.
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
        let browser_sessions = browser_session_keys(pool, settings, environment)?;
        let rotation = KeyRotation::new(
            browser_sessions.clone(),
            BrowserSessionRows,
            AuditedKeyChanges {
                tenant: TenantId::new(crate::AUDIT_TENANT)?,
            },
            RotationSchedule::default(),
        )?;
        rotation.start(PassTime::StoreClock).await?;
        Ok(Self {
            rings,
            browser_sessions,
            rotation: Arc::new(rotation),
        })
    }

    /// The keys the session routes seal with. The loops of [`Self::spawn`] refresh them.
    #[must_use]
    pub fn browser_sessions(&self) -> BrowserSessionKeys {
        self.browser_sessions.clone()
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
    ) -> Result<Router, QuotaError> {
        mount_rotate_keys_route(operations, self.rings.clone(), ops.admin_token.as_ref())
    }

    /// Runs the rotation and the cache refresh until shutdown. Any number of processes may run
    /// them, because each step locks the ring in PostgreSQL.
    pub fn spawn(&self, tasks: &mut TaskSupervisor, shutdown: &ShutdownToken) {
        let restart = RestartPolicy::Restart {
            max_restarts: LOOP_RESTARTS,
        };
        let (rotation, token) = (Arc::clone(&self.rotation), shutdown.child_token());
        tasks.spawn(ROTATION_LOOP, restart, move || {
            let (rotation, token) = (Arc::clone(&rotation), token.clone());
            async move { report(ROTATION_LOOP, rotation.run(ROTATION_LOOP, &token).await) }
        });
        let (rotation, token) = (Arc::clone(&self.rotation), shutdown.child_token());
        tasks.spawn(REFRESH_LOOP, restart, move || {
            let (rotation, token) = (Arc::clone(&rotation), token.clone());
            async move {
                let outcome = rotation.run_refresh(REFRESH_LOOP, &token).await;
                report(REFRESH_LOOP, outcome);
            }
        });
    }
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

/// Merges `POST /admin/keys/rotate` into `operations` only when `ops.admin_token` is configured.
///
/// The route sits behind its own in-memory IP limiter.
///
/// # Errors
///
/// Returns an error when the rotation quota is invalid.
pub fn mount_rotate_keys_route(
    operations: Router,
    rings: impl KeyRotationRequests,
    admin_token: Option<&LiveSecret>,
) -> Result<Router, QuotaError> {
    let Some(token) = admin_token else {
        return Ok(operations);
    };
    let limits = crate::operator_ip_limits(ROTATE_KEYS_REQUESTS_PER_PERIOD, ROTATE_KEYS_PERIOD)?;
    let route = rotate_keys_router(rings, token.clone());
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
