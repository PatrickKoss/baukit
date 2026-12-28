use std::num::NonZeroU32;

use baukit_audit::{
    ActivityActor, ActivityError, FeedOwner, NewActivity, Outcome, PostgresActivityLog,
    TransactionalActivityLog as _,
};
use baukit_auth::access::Caller;
use baukit_core::clock::{Clock as _, SystemClock};
use baukit_data_subject::activity::{ActivityLabels, LabelSet, WantedLabels};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use {{ context.app_crate }}_ports::RepositoryError;
use {{ context.app_crate }}_ports::activity::{ITEM_TARGET, ItemActivity};

use crate::{PostgresItemRepository, credentials, sync_owner_id};

impl PostgresItemRepository {
    /// Adds `action` to the feed of the account `subject`, in the transaction of the change.
    ///
    /// Call it after `credentials::recheck`, so that a refused write leaves no entry.
    pub(crate) async fn record_activity(
        &self,
        connection: &mut PgConnection,
        caller: &Caller,
        subject: &str,
        action: ItemActivity,
        item: Uuid,
    ) -> Result<(), RepositoryError> {
        let via = caller.via().ok_or(RepositoryError::PermissionDenied)?;
        let account = credentials::ensure_user_id(&mut *connection, subject)
            .await
            .map_err(RepositoryError::unavailable)?;
        let activity = NewActivity {
            owner: FeedOwner::Account(account),
            actor: ActivityActor::Owner,
            via,
            action,
            target: Some(item),
            count: NonZeroU32::MIN,
            outcome: Outcome::Succeeded,
        };
        PostgresActivityLog::new(self.pool.clone())
            .record_in(connection, activity, SystemClock.now())
            .await
            .map_err(RepositoryError::unavailable)
    }
}

/// Names the items in an activity feed. A deleted item has no name.
#[derive(Clone, Debug)]
pub struct ItemLabels {
    pool: PgPool,
}

impl ItemLabels {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

impl ActivityLabels for ItemLabels {
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn labels(&self, owner: Uuid, wanted: &WantedLabels) -> Result<LabelSet, ActivityError> {
        let ids: Vec<Uuid> = wanted.targets(ITEM_TARGET).collect();
        let mut labels = LabelSet::default();
        if ids.is_empty() {
            return Ok(labels);
        }
        let mut connection = baukit_ops::acquire(&self.pool).await?;
        let subject: Option<String> =
            sqlx::query_scalar("SELECT subject FROM user_identities WHERE user_id = $1")
                .bind(owner)
                .fetch_optional(&mut *connection)
                .await?;
        let Some(subject) = subject else {
            return Ok(labels);
        };
        let names: Vec<(Uuid, String)> = sqlx::query_as(
            "SELECT id, name FROM items \
             WHERE owner_id = $1 AND id = ANY($2) AND deleted_at IS NULL",
        )
        .bind(sync_owner_id(&subject))
        .bind(ids)
        .fetch_all(&mut *connection)
        .await?;
        for (id, name) in names {
            labels.name_target(ITEM_TARGET, id, name);
        }
        Ok(labels)
    }
}
