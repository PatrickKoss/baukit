use sqlx::{Connection as _, PgConnection, PgPool};
use uuid::Uuid;

use crate::postgres::lock_owner;

mod sealed {
    pub trait Sealed {}

    impl Sealed for &sqlx::PgPool {}
    impl Sealed for &mut sqlx::PgConnection {}
}

/// Where an erase function runs: `&PgPool` or `&mut PgConnection`.
pub trait ErasureDatabase: sealed::Sealed {
    /// Takes the owner's lock and then runs `delete`, which binds the owner as `$1`.
    ///
    /// A delete that waited for the lock itself would miss the rows committed during the wait,
    /// because `READ COMMITTED` takes its snapshot when a statement starts. The lock lasts until
    /// the delete has committed.
    fn erase_rows(
        self,
        delete: &'static str,
        owner_id: Uuid,
    ) -> impl Future<Output = Result<u64, sqlx::Error>> + Send;
}

impl ErasureDatabase for &PgPool {
    async fn erase_rows(self, delete: &'static str, owner_id: Uuid) -> Result<u64, sqlx::Error> {
        let mut transaction = self.begin().await?;
        let deleted = lock_and_delete(&mut transaction, delete, owner_id).await?;
        transaction.commit().await?;
        Ok(deleted)
    }
}

impl ErasureDatabase for &mut PgConnection {
    /// Runs directly in the caller's transaction. A savepoint that fails or is dropped halfway
    /// makes sqlx 0.9.1 roll back that transaction, and later writes would commit one by one.
    async fn erase_rows(self, delete: &'static str, owner_id: Uuid) -> Result<u64, sqlx::Error> {
        if self.is_in_transaction() {
            return lock_and_delete(self, delete, owner_id).await;
        }
        let mut transaction = self.begin().await?;
        let deleted = lock_and_delete(&mut transaction, delete, owner_id).await?;
        transaction.commit().await?;
        Ok(deleted)
    }
}

async fn lock_and_delete(
    connection: &mut PgConnection,
    delete: &'static str,
    owner_id: Uuid,
) -> Result<u64, sqlx::Error> {
    lock_owner(&mut *connection, owner_id).await?;
    Ok(sqlx::query(delete)
        .bind(owner_id)
        .execute(connection)
        .await?
        .rows_affected())
}
