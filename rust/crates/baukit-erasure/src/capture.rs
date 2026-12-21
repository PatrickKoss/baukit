//! Erase a subject's captured cassettes in the same run as its product data.

use std::{any::Any, io};

use baukit_core::savepoint::require_open_transaction;
use baukit_http::capture::CaptureLayer;

use crate::{PgUnitOfWork, ProductErasure};

/// Wraps a [`ProductErasure`] so erasing a subject also deletes the cassettes
/// that `baukit_http::capture` recorded for it and for the product's
/// [`further_subjects`](ProductErasure::further_subjects).
///
/// Pass the layer `CaptureLayer::from_config` returned; `None` means capture is
/// off and only the product erasure runs. The cassettes go after the product
/// rows, before the transaction commits, so a retried erasure deletes any
/// cassette a failed run left.
///
/// # Same directory, same key
///
/// This deletes only cassettes in the directory its own process sees, matched by
/// the subject hash under its own key. The erasing process needs the same
/// `[replay]` directory and key as the process that captures. A worker on another
/// pod or disk, or with another key, finds nothing and the erasure still
/// succeeds. Only the purge after [`CASSETTE_RETENTION`] then removes the
/// cassettes, and it runs in the capturing process.
///
/// [`CASSETTE_RETENTION`]: baukit_http::capture::CASSETTE_RETENTION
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

/// The erasure service checks a unit of work only after the whole wrapped call.
async fn require_open<U: Send + 'static>(work: &mut U) -> Result<(), sqlx::Error> {
    match (work as &mut (dyn Any + Send)).downcast_mut::<PgUnitOfWork>() {
        Some(work) => require_open_transaction(work.connection()).await,
        None => Ok(()),
    }
}

impl<U: Send + 'static, E: ProductErasure<U>> ProductErasure<U> for CassetteErasure<E> {
    async fn erase(&self, work: &mut U, subject: &str) -> Result<(), sqlx::Error> {
        let Some(capture) = self.capture.clone() else {
            return self.product.erase(work, subject).await;
        };
        let mut subjects = self.product.further_subjects(work, subject).await?;
        require_open(work).await?;
        subjects.push(subject.to_owned());
        self.product.erase(work, subject).await?;
        require_open(work).await?;
        tokio::task::spawn_blocking(move || {
            subjects
                .iter()
                .try_for_each(|subject| capture.erase_subject(subject).map(drop))
        })
        .await
        .map_err(|error| sqlx::Error::Io(io::Error::other(error)))?
        .map_err(|error| sqlx::Error::Io(io::Error::other(error)))
    }

    async fn further_subjects(
        &self,
        work: &mut U,
        subject: &str,
    ) -> Result<Vec<String>, sqlx::Error> {
        self.product.further_subjects(work, subject).await
    }
}
