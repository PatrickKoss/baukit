use super::{PostgresSuiteLinkStore, links_for_erasure};
use crate::{
    domain::{SUITE_JOB_TYPES, SuiteLink},
    ports::{SuiteErasureLinks, SuiteStoreError},
};
use baukit_core::{
    error_text::sqlx_error_without_values,
    savepoint::{lend_transaction, take_back_transaction},
};
use baukit_erasure::{ErasureError, PgUnitOfWork, ProductErasure};
use sqlx::PgConnection;
use std::sync::Arc;
use uuid::Uuid;

pub(super) async fn take_owner_lock(
    connection: &mut PgConnection,
    owner: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
        .bind(format!("baukit_suite.owner:{owner}"))
        .execute(connection)
        .await
        .map(drop)
}

/// A fenced transaction that did not open. An erased profile has no suite rows, so its caller gets
/// the answer for a missing one, and the fence refuses its next request with `profile_erased`.
pub(super) fn refused(error: ErasureError) -> SuiteStoreError {
    match error {
        ErasureError::ProfileErased => {
            tracing::info!("suite write refused for a session of an erased profile");
            SuiteStoreError::NotFound
        }
        ErasureError::Database(error) => super::storage(error),
        error => {
            let causes =
                std::iter::successors(std::error::Error::source(&error), |cause| cause.source());
            match causes
                .filter_map(|cause| cause.downcast_ref())
                .find(|cause| baukit_jobs::is_database_outage(cause))
            {
                Some(cause) => {
                    SuiteStoreError::Unavailable(baukit_jobs::database_error_without_values(cause))
                }
                None => super::storage(error),
            }
        }
    }
}

/// Product-owned subject lookup. Implement both reads against the same identity mapping.
pub trait SuiteErasureOwnerLookup: Send + Sync + 'static {
    /// Resolves the owner before remote revokes. No transaction is open.
    fn owner(
        &self,
        subject: &str,
    ) -> impl Future<Output = Result<Option<Uuid>, sqlx::Error>> + Send;
    /// Resolves the owner without row locks, before suite takes its owner advisory lock.
    fn owner_in_transaction(
        &self,
        connection: &mut PgConnection,
        subject: &str,
    ) -> impl Future<Output = Result<Option<Uuid>, sqlx::Error>> + Send;
    /// Locks the product owner row with `FOR UPDATE` after the suite advisory lock.
    /// This waits for domain writes and their outbox jobs before suite cleanup starts.
    fn lock_owner_in_transaction(
        &self,
        connection: &mut PgConnection,
        owner: Uuid,
    ) -> impl Future<Output = Result<(), sqlx::Error>> + Send;
}
/// Deletes suite rows before delegating to product erasure in the same transaction.
pub struct PostgresSuiteErasure<O, E> {
    store: PostgresSuiteLinkStore,
    owners: Arc<O>,
    product: Arc<E>,
}
impl<O: SuiteErasureOwnerLookup, E: ProductErasure> PostgresSuiteErasure<O, E> {
    /// Wraps the product's deletion implementation.
    pub fn new(store: PostgresSuiteLinkStore, owners: Arc<O>, product: Arc<E>) -> Self {
        Self {
            store,
            owners,
            product,
        }
    }

    async fn erase_rows(&self, work: &mut PgUnitOfWork, subject: &str) -> Result<(), sqlx::Error> {
        let connection = work.connection();
        lend_transaction(connection).await?;
        let owner = self
            .owners
            .owner_in_transaction(connection, subject)
            .await?;
        if let Some(owner) = owner {
            take_owner_lock(connection, owner).await?;
            self.owners
                .lock_owner_in_transaction(connection, owner)
                .await?;
        }
        take_back_transaction(connection)
            .await
            .inspect_err(super::warn_of("SuiteErasureOwnerLookup"))?;
        if let Some(owner) = owner {
            self.store.erase_owner(connection, owner).await?;
        }
        self.product.erase(work, subject).await
    }
}
impl<O: SuiteErasureOwnerLookup, E: ProductErasure> ProductErasure for PostgresSuiteErasure<O, E> {
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn erase(&self, work: &mut PgUnitOfWork, subject: &str) -> Result<(), sqlx::Error> {
        self.erase_rows(work, subject)
            .await
            .map_err(sqlx_error_without_values)
    }

    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn further_subjects(
        &self,
        work: &mut PgUnitOfWork,
        subject: &str,
    ) -> Result<Vec<String>, sqlx::Error> {
        self.product
            .further_subjects(work, subject)
            .await
            .map_err(sqlx_error_without_values)
    }
}
impl<O: SuiteErasureOwnerLookup, E: ProductErasure> SuiteErasureLinks
    for PostgresSuiteErasure<O, E>
{
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn links_for_erasure(&self, subject: &str) -> Result<Vec<SuiteLink>, SuiteStoreError> {
        match self.owners.owner(subject).await.map_err(super::storage)? {
            Some(owner) => self
                .store
                .links_for_owner_erasure(owner)
                .await
                .map_err(super::storage),
            None => Ok(Vec::new()),
        }
    }
}

impl PostgresSuiteLinkStore {
    /// Links that a peer may still consider active. Call before the erasure transaction.
    ///
    /// # Errors
    ///
    /// Returns the `sqlx::Error` when the link query fails.
    pub async fn links_for_owner_erasure(
        &self,
        owner: Uuid,
    ) -> Result<Vec<SuiteLink>, sqlx::Error> {
        links_for_erasure(&self.pool, owner).await
    }
    /// Deletes suite jobs and every suite row in the product's erasure transaction.
    /// Follow the crate lock order when locking product rows.
    /// `PostgresSuiteErasure` takes the owner locks before calling this method.
    ///
    /// # Errors
    ///
    /// Returns the `sqlx::Error` of the lock, select or delete that failed.
    pub async fn erase_owner(
        &self,
        connection: &mut sqlx::PgConnection,
        owner: Uuid,
    ) -> Result<(), sqlx::Error> {
        take_owner_lock(connection, owner).await?;
        sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM suite_links WHERE user_id=$1 ORDER BY id FOR UPDATE",
        )
        .bind(owner)
        .fetch_all(&mut *connection)
        .await?;
        sqlx::query("DELETE FROM job_outbox WHERE id=ANY(ARRAY(SELECT id FROM job_outbox WHERE job_type=ANY($2) AND payload->>'link_id' IN (SELECT id::text FROM suite_links WHERE user_id=$1) ORDER BY id FOR UPDATE))")
            .bind(owner).bind(SUITE_JOB_TYPES.as_slice()).execute(&mut *connection).await?;
        for statement in [
            "DELETE FROM suite_inbound_events WHERE user_id=$1",
            "DELETE FROM suite_link_codes WHERE user_id=$1",
            "DELETE FROM suite_link_requests WHERE user_id=$1",
            "DELETE FROM suite_links WHERE user_id=$1",
        ] {
            sqlx::query(statement)
                .bind(owner)
                .execute(&mut *connection)
                .await?;
        }
        Ok(())
    }
}
