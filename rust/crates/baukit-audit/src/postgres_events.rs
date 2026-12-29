use std::collections::BTreeSet;

use jiff::Timestamp;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::{
    Actor, AuditAction, AuditError, AuditEvent, AuditEvents, ChangedClientGrant, ChangedConsent,
    Code, ConfidentialRead, SubjectRef, TenantId, TransactionalAuditEvents, append_in_transaction,
};

/// [`AuditEvents`] on the `baukit_audit_*` tables for one tenant. Account ids become
/// pseudonyms in `baukit_audit_subjects`; an erasure deletes the pseudonym after its entry.
#[derive(Clone, Debug)]
pub struct PostgresAuditEvents {
    pool: PgPool,
    tenant: TenantId,
}

impl PostgresAuditEvents {
    #[must_use]
    pub const fn new(pool: PgPool, tenant: TenantId) -> Self {
        Self { pool, tenant }
    }

    #[must_use]
    pub const fn tenant(&self) -> &TenantId {
        &self.tenant
    }
}

impl AuditEvents for PostgresAuditEvents {
    async fn record(&self, action: AuditAction<'_>, at: Timestamp) -> Result<(), AuditError> {
        let mut transaction = self.pool.begin().await?;
        self.record_in(&mut transaction, action, at).await?;
        transaction.commit().await?;
        Ok(())
    }
}

impl TransactionalAuditEvents for PostgresAuditEvents {
    async fn record_in(
        &self,
        connection: &mut PgConnection,
        action: AuditAction<'_>,
        at: Timestamp,
    ) -> Result<(), AuditError> {
        let event = resolve(connection, &self.tenant, action).await?;
        append_in_transaction(connection, &self.tenant, &event, at).await?;
        if let AuditAction::SubjectErased { account, .. } = action {
            forget_in(connection, &self.tenant, account).await?;
        }
        Ok(())
    }
}

async fn resolve(
    connection: &mut PgConnection,
    tenant: &TenantId,
    action: AuditAction<'_>,
) -> Result<AuditEvent, AuditError> {
    Ok(match action {
        AuditAction::Login {
            account,
            method,
            outcome,
        } => AuditEvent::Login {
            subject: pseudonym_in(connection, tenant, account).await?,
            method,
            outcome,
        },
        AuditAction::RoleChanged {
            actor,
            account,
            role,
            change,
        } => AuditEvent::RoleChanged {
            actor: actor_in(connection, tenant, actor).await?,
            subject: pseudonym_in(connection, tenant, account).await?,
            role: role.clone(),
            change,
        },
        AuditAction::ApiTokenCreated {
            account,
            token_id,
            permissions,
            ask_first,
        } => {
            let subject = pseudonym_in(connection, tenant, account).await?;
            token_created(subject, token_id, permissions, ask_first)
        }
        AuditAction::ApiTokenRevoked { account, token_id } => {
            let subject = pseudonym_in(connection, tenant, account).await?;
            token_revoked(subject, token_id)
        }
        AuditAction::DataExported {
            account,
            request_id,
        } => AuditEvent::DataExported {
            actor: Actor::System,
            subject: pseudonym_in(connection, tenant, account).await?,
            request_id,
        },
        AuditAction::OwnDataExported {
            account,
            request_id,
        } => own_export(connection, tenant, account, request_id).await?,
        AuditAction::SubjectErased {
            account,
            request_id,
            by_subject,
        } => {
            let subject = pseudonym_in(connection, tenant, account).await?;
            subject_erased(subject, request_id, by_subject)
        }
        AuditAction::ConfigChanged { actor, key } => AuditEvent::ConfigChanged {
            actor: actor_in(connection, tenant, actor).await?,
            key: key.clone(),
        },
        AuditAction::ConsentChanged(consent) => {
            consent_changed(connection, tenant, consent).await?
        }
        AuditAction::BillingChanged(sale) => AuditEvent::BillingChanged {
            subject: pseudonym_in(connection, tenant, sale.account).await?,
            change: sale.change,
            reference: sale.reference.clone(),
        },
        AuditAction::ConfidentialRead(read) => confidential_read(connection, tenant, read).await?,
        AuditAction::ClientGrantChanged(grant) => grant_changed(connection, tenant, grant).await?,
    })
}

fn token_created(
    subject: SubjectRef,
    token_id: Uuid,
    permissions: &BTreeSet<Code>,
    ask_first: &BTreeSet<Code>,
) -> AuditEvent {
    AuditEvent::ApiTokenCreated {
        actor: Actor::Subject(subject),
        subject,
        token_id,
        permissions: Some(permissions.clone()),
        ask_first: Some(ask_first.clone()),
    }
}

const fn token_revoked(subject: SubjectRef, token_id: Uuid) -> AuditEvent {
    AuditEvent::ApiTokenRevoked {
        actor: Actor::Subject(subject),
        subject,
        token_id,
    }
}

async fn consent_changed(
    connection: &mut PgConnection,
    tenant: &TenantId,
    consent: ChangedConsent<'_>,
) -> Result<AuditEvent, AuditError> {
    Ok(AuditEvent::ConsentChanged {
        subject: pseudonym_in(connection, tenant, consent.account).await?,
        purpose: consent.purpose.clone(),
        policy_version: consent.policy_version.clone(),
        change: consent.change,
        given_at: consent.given_at,
    })
}

async fn grant_changed(
    connection: &mut PgConnection,
    tenant: &TenantId,
    grant: ChangedClientGrant<'_>,
) -> Result<AuditEvent, AuditError> {
    let subject = pseudonym_in(connection, tenant, grant.account).await?;
    Ok(AuditEvent::ClientGrantChanged {
        actor: Actor::Subject(subject),
        subject,
        grant_id: grant.grant_id,
        change: grant.change,
        permissions: grant.permissions.clone(),
        ask_first: Some(grant.ask_first.clone()),
    })
}

async fn own_export(
    connection: &mut PgConnection,
    tenant: &TenantId,
    account: &str,
    request_id: Uuid,
) -> Result<AuditEvent, AuditError> {
    let subject = pseudonym_in(connection, tenant, account).await?;
    Ok(AuditEvent::DataExported {
        actor: Actor::Subject(subject),
        subject,
        request_id,
    })
}

const fn subject_erased(subject: SubjectRef, request_id: Uuid, by_subject: bool) -> AuditEvent {
    let actor = if by_subject {
        Actor::Subject(subject)
    } else {
        Actor::System
    };
    AuditEvent::SubjectErased {
        actor,
        subject,
        request_id,
    }
}

async fn confidential_read(
    connection: &mut PgConnection,
    tenant: &TenantId,
    read: ConfidentialRead<'_>,
) -> Result<AuditEvent, AuditError> {
    Ok(AuditEvent::ConfidentialRead {
        actor: actor_in(connection, tenant, read.actor).await?,
        table: read.table.clone(),
        record_id: read.record_id,
        purpose: read.purpose.clone(),
    })
}

async fn actor_in(
    connection: &mut PgConnection,
    tenant: &TenantId,
    actor: Option<&str>,
) -> Result<Actor, AuditError> {
    Ok(match actor {
        Some(account) => Actor::Subject(pseudonym_in(connection, tenant, account).await?),
        None => Actor::System,
    })
}

pub(crate) async fn pseudonym_in(
    connection: &mut PgConnection,
    tenant: &TenantId,
    external_id: &str,
) -> Result<SubjectRef, AuditError> {
    sqlx::query(
        "INSERT INTO baukit_audit_subjects (tenant_id, subject, external_id) \
         VALUES ($1, $2, $3) ON CONFLICT (tenant_id, external_id) DO NOTHING",
    )
    .bind(tenant.as_str())
    .bind(Uuid::new_v4())
    .bind(external_id)
    .execute(&mut *connection)
    .await?;
    let subject: Uuid = sqlx::query_scalar(
        "SELECT subject FROM baukit_audit_subjects WHERE tenant_id = $1 AND external_id = $2",
    )
    .bind(tenant.as_str())
    .bind(external_id)
    .fetch_one(&mut *connection)
    .await?;
    Ok(SubjectRef::from_uuid(subject))
}

pub(crate) async fn forget_in(
    connection: &mut PgConnection,
    tenant: &TenantId,
    external_id: &str,
) -> Result<bool, AuditError> {
    let result =
        sqlx::query("DELETE FROM baukit_audit_subjects WHERE tenant_id = $1 AND external_id = $2")
            .bind(tenant.as_str())
            .bind(external_id)
            .execute(&mut *connection)
            .await?;
    Ok(result.rows_affected() > 0)
}
