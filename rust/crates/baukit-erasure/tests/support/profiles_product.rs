use baukit_erasure::ProductErasure;

pub struct Product;
impl ProductErasure for Product {
    async fn erase(
        &self,
        work: &mut baukit_erasure::PgUnitOfWork,
        subject: &str,
    ) -> Result<(), sqlx::Error> {
        let connection = work.connection();
        sqlx::query("DELETE FROM profiles WHERE subject = $1")
            .bind(subject)
            .execute(connection)
            .await?;
        Ok(())
    }
}
