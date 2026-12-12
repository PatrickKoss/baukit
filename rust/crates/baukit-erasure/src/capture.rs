//! Erase a subject's captured cassettes in the same run as its product data.

use std::io;

use baukit_http::capture::CaptureLayer;
use sqlx::PgConnection;

use crate::ProductErasure;

/// Wraps a [`ProductErasure`] so erasing a subject also deletes the cassettes
/// that `baukit_http::capture` recorded for it.
///
/// Pass the layer `CaptureLayer::from_config` returned; `None` means capture is
/// off and only the product erasure runs. The cassettes go after the product
/// rows, before the transaction commits, so a retried erasure deletes any
/// cassette a failed run left.
pub struct CassetteErasure<E> {
    product: E,
    capture: Option<CaptureLayer>,
}

impl<E> CassetteErasure<E> {
    /// Wraps `product`, deleting cassettes from `capture` when it is set.
    #[must_use]
    pub const fn new(product: E, capture: Option<CaptureLayer>) -> Self {
        Self { product, capture }
    }
}

impl<E: ProductErasure> ProductErasure for CassetteErasure<E> {
    async fn erase(&self, connection: &mut PgConnection, subject: &str) -> Result<(), sqlx::Error> {
        self.product.erase(connection, subject).await?;
        let Some(capture) = self.capture.clone() else {
            return Ok(());
        };
        let subject = subject.to_owned();
        tokio::task::spawn_blocking(move || capture.erase_subject(&subject))
            .await
            .map_err(|error| sqlx::Error::Io(io::Error::other(error)))?
            .map_err(|error| sqlx::Error::Io(io::Error::other(error)))?;
        Ok(())
    }
}
