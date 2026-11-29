use baukit_erasure::ProductErasure;
use sqlx::PgConnection;

pub struct Product;
impl ProductErasure for Product {
    async fn erase(&self, connection: &mut PgConnection, subject: &str) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM profiles WHERE subject = $1")
            .bind(subject)
            .execute(connection)
            .await?;
        Ok(())
    }
}
