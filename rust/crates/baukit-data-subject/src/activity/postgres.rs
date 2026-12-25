use baukit_audit::ActivityError;
use baukit_core::clock::{Clock, SystemClock};
use jiff::Timestamp;
use jiff_sqlx::ToSqlx as _;
use sqlx::PgPool;
use uuid::Uuid;

use super::{ActivityLabels, LabelSet, WantedLabels};

const API_TOKEN: &str = "api_token";
const CLIENT_GRANT: &str = "client_grant";

/// Names the API tokens and client grants of an account, as credentials and as targets.
///
/// It reads the tables `api_tokens` and `client_grants` of `baukit-auth`, so their `owner_id` must
/// be the id of the account in the feed. A client without a label shows its client id.
#[derive(Clone, Debug)]
pub struct PostgresCredentialLabels<C = SystemClock> {
    pool: PgPool,
    clock: C,
}

impl PostgresCredentialLabels {
    /// Reads the names through `pool`.
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self {
            pool,
            clock: SystemClock,
        }
    }
}

impl<C> PostgresCredentialLabels<C> {
    /// Decides with `clock` whether a credential has expired.
    #[must_use]
    pub fn with_clock<D: Clock>(self, clock: D) -> PostgresCredentialLabels<D> {
        PostgresCredentialLabels {
            pool: self.pool,
            clock,
        }
    }

    async fn api_tokens(
        &self,
        owner: Uuid,
        ids: &[Uuid],
        now: Timestamp,
    ) -> Result<Vec<(Uuid, String, bool)>, ActivityError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        Ok(sqlx::query_as(
            "SELECT id, name, revoked_at IS NULL AND (expires_at IS NULL OR expires_at > $3)
             FROM api_tokens WHERE owner_id = $1 AND id = ANY($2)",
        )
        .bind(owner)
        .bind(ids)
        .bind(now.to_sqlx())
        .fetch_all(&self.pool)
        .await?)
    }

    async fn client_grants(
        &self,
        owner: Uuid,
        ids: &[Uuid],
        now: Timestamp,
    ) -> Result<Vec<(Uuid, String, bool)>, ActivityError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        Ok(sqlx::query_as(
            "SELECT id, COALESCE(label, client_id),
                    revoked_at IS NULL AND replaced_at IS NULL AND expires_at > $3
             FROM client_grants WHERE owner_id = $1 AND id = ANY($2)",
        )
        .bind(owner)
        .bind(ids)
        .bind(now.to_sqlx())
        .fetch_all(&self.pool)
        .await?)
    }
}

impl<C: Clock> ActivityLabels for PostgresCredentialLabels<C> {
    async fn labels(&self, owner: Uuid, wanted: &WantedLabels) -> Result<LabelSet, ActivityError> {
        let now = self.clock.now();
        let tokens: Vec<Uuid> = wanted
            .api_tokens()
            .iter()
            .copied()
            .chain(wanted.targets(API_TOKEN))
            .collect();
        let grants: Vec<Uuid> = wanted
            .oauth_clients()
            .iter()
            .copied()
            .chain(wanted.targets(CLIENT_GRANT))
            .collect();
        let mut labels = LabelSet::default();
        for (id, name, active) in self.api_tokens(owner, &tokens, now).await? {
            labels.name_target(API_TOKEN, id, name.as_str());
            labels.name_api_token(id, name, active);
        }
        for (id, name, active) in self.client_grants(owner, &grants, now).await? {
            labels.name_target(CLIENT_GRANT, id, name.as_str());
            labels.name_oauth_client(id, name, active);
        }
        Ok(labels)
    }
}
