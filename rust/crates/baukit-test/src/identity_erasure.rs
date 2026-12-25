use crate::FakeIdentityAccountDeleter;
use baukit_erasure::IdentityDeletionError;
use serde_json::Value;
use std::{error::Error, future::Future, sync::Arc};
use uuid::Uuid;

/// Counts and fence state from the product's actual persistence adapter.
#[derive(Clone, Debug)]
pub struct IdentityErasureSnapshot {
    /// Rows in the product's complete owned-resource inventory.
    pub product_rows: u64,
    /// Identity deletion jobs containing this subject.
    pub identity_jobs: u64,
    /// All rows containing the raw subject, including outbox payloads.
    pub raw_subject_rows: u64,
    /// Whether subject resolution is fenced.
    pub fenced: bool,
}
/// HTTP observation from the real endpoint wiring.
#[derive(Clone, Debug, PartialEq)]
pub struct IdentityErasureResponse {
    /// HTTP status code.
    pub status: u16,
    /// Decoded product response body.
    pub body: Value,
}
/// Routes the conformance check calls. `status_path` contains `{operation}`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IdentityErasureRoutes {
    /// HTTP method of the erasure request, such as `DELETE` or `POST`.
    pub erase_method: String,
    /// Path of the erasure request.
    pub erase_path: String,
    /// Path of the subject-authorized status read, with an `{operation}` placeholder.
    pub status_path: String,
    /// Path of a profile-resolving `GET` endpoint.
    pub resolve_path: String,
}
impl Default for IdentityErasureRoutes {
    /// The template routes: `DELETE /me`, `GET /me/erasures/{operation}` and `GET /me`.
    fn default() -> Self {
        Self {
            erase_method: "DELETE".into(),
            erase_path: "/me".into(),
            status_path: "/me/erasures/{operation}".into(),
            resolve_path: "/me".into(),
        }
    }
}
impl IdentityErasureRoutes {
    fn status(&self, operation: Uuid) -> String {
        self.status_path
            .replace("{operation}", &operation.to_string())
    }
}
/// One authenticated request the conformance check sends through the product router.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IdentityErasureRequest<'a> {
    /// HTTP method.
    pub method: &'a str,
    /// Path from [`IdentityErasureRoutes`].
    pub path: &'a str,
    /// `Idempotency-Key` header value, sent only on erasure requests.
    pub idempotency_key: Option<&'a str>,
}
/// Product endpoint and worker adapter for identity erasure conformance.
pub trait IdentityErasureAdapter {
    /// Failure type, excluded from safe conformance diagnostics.
    type Error: Error + Send + Sync + 'static;
    /// Seeds the owned-resource graph and installs the supplied provider fake.
    fn seed<'a>(
        &'a mut self,
        subject: &'a str,
        fake: Arc<FakeIdentityAccountDeleter>,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send + 'a;
    /// Sends `request` as `subject` through the product's real authenticated router.
    fn request<'a>(
        &'a self,
        subject: &'a str,
        request: IdentityErasureRequest<'a>,
    ) -> impl Future<Output = Result<IdentityErasureResponse, Self::Error>> + Send + 'a;
    /// Executes the registered worker until the identity operation completes.
    fn run_worker(&self) -> impl Future<Output = Result<(), Self::Error>> + Send;
    /// Counts the product inventory, identity jobs, and every raw-subject location.
    fn snapshot<'a>(
        &'a self,
        subject: &'a str,
    ) -> impl Future<Output = Result<IdentityErasureSnapshot, Self::Error>> + Send + 'a;
}
struct Client<'a, A> {
    adapter: &'a A,
    routes: &'a IdentityErasureRoutes,
}
impl<A: IdentityErasureAdapter> Client<'_, A> {
    async fn erase(
        &self,
        subject: &str,
        key: &str,
    ) -> Result<IdentityErasureResponse, IdentityErasureConformanceError> {
        self.send(
            subject,
            &self.routes.erase_method,
            &self.routes.erase_path,
            Some(key),
        )
        .await
    }
    async fn status(
        &self,
        subject: &str,
        operation: Uuid,
    ) -> Result<IdentityErasureResponse, IdentityErasureConformanceError> {
        self.send(subject, "GET", &self.routes.status(operation), None)
            .await
    }
    async fn resolve(
        &self,
        subject: &str,
    ) -> Result<IdentityErasureResponse, IdentityErasureConformanceError> {
        self.send(subject, "GET", &self.routes.resolve_path, None)
            .await
    }
    async fn send(
        &self,
        subject: &str,
        method: &str,
        path: &str,
        idempotency_key: Option<&str>,
    ) -> Result<IdentityErasureResponse, IdentityErasureConformanceError> {
        let request = IdentityErasureRequest {
            method,
            path,
            idempotency_key,
        };
        self.adapter.request(subject, request).await.map_err(failed)
    }
}
/// Safe conformance failure, without subjects or provider diagnostics.
#[derive(Debug, thiserror::Error)]
#[error("identity erasure conformance failed: {0}")]
pub struct IdentityErasureConformanceError(String);
fn require(condition: bool, message: &str) -> Result<(), IdentityErasureConformanceError> {
    if condition {
        Ok(())
    } else {
        Err(IdentityErasureConformanceError(message.into()))
    }
}
fn failed<E>(_: E) -> IdentityErasureConformanceError {
    IdentityErasureConformanceError("adapter call failed".into())
}

/// Verifies durable acceptance, replay, fences, worker completion, subject removal, and that a key
/// another subject used behaves like an unused one.
///
/// # Errors
///
/// Returns [`IdentityErasureConformanceError`] naming the first failed check, such
/// as equal subjects, a malformed status path, a failed adapter call, or a missing
/// replay, fence or removal behavior.
pub async fn check_identity_erasure_conformance<A: IdentityErasureAdapter>(
    adapter: &mut A,
    routes: &IdentityErasureRoutes,
    subject: &str,
    foreign_subject: &str,
) -> Result<(), IdentityErasureConformanceError> {
    require(
        !subject.is_empty() && !foreign_subject.is_empty() && subject != foreign_subject,
        "two distinct subjects are required",
    )?;
    require(
        routes.status_path.contains("{operation}"),
        "status path needs an {operation} placeholder",
    )?;
    let fake = Arc::new(FakeIdentityAccountDeleter::default());
    fake.push_outcome(Err(IdentityDeletionError::Retryable));
    adapter
        .seed(subject, Arc::clone(&fake))
        .await
        .map_err(failed)?;
    let seeded = adapter.snapshot(subject).await.map_err(failed)?;
    require(
        seeded.product_rows > 0 && !seeded.fenced,
        "fixture must seed unfenced product rows",
    )?;
    let key = Uuid::now_v7().to_string();
    let operation =
        check_pending_phase(adapter, routes, subject, foreign_subject, &fake, &key).await?;
    check_completion_phase(adapter, routes, subject, &fake, &key, operation).await?;
    check_key_of_another_subject(adapter, routes, foreign_subject, &key, operation).await
}

async fn check_pending_phase<A: IdentityErasureAdapter>(
    adapter: &A,
    routes: &IdentityErasureRoutes,
    subject: &str,
    foreign_subject: &str,
    fake: &FakeIdentityAccountDeleter,
    key: &str,
) -> Result<Uuid, IdentityErasureConformanceError> {
    let client = Client { adapter, routes };
    let pending = client.erase(subject, key).await?;
    require(
        pending.status == 202 && pending.body["status"] == "pending",
        "IdP failure must return durable pending acceptance",
    )?;
    let operation = pending.body["operationId"]
        .as_str()
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or_else(|| failed(()))?;
    let snapshot = adapter.snapshot(subject).await.map_err(failed)?;
    require(
        snapshot.product_rows == 0 && snapshot.identity_jobs == 1 && snapshot.fenced,
        "pending erasure must remove product rows, fence the subject and retain one job",
    )?;
    require(
        fake.calls() == [subject],
        "inline provider deletion must be attempted once",
    )?;
    require(
        client.status(subject, operation).await?.body == pending.body,
        "status must report the pending receipt",
    )?;
    require(
        client.erase(subject, key).await? == pending,
        "pending replay must return the same response",
    )?;
    require(
        client.status(foreign_subject, operation).await?.status == 404,
        "foreign receipt lookup must return 404",
    )?;
    let fenced = client.resolve(subject).await?;
    require(
        fenced.status == 401 && fenced.body["error"]["code"] == "profile_erased",
        "fenced subject resolution must reject profile recreation",
    )?;
    Ok(operation)
}

async fn check_completion_phase<A: IdentityErasureAdapter>(
    adapter: &A,
    routes: &IdentityErasureRoutes,
    subject: &str,
    fake: &FakeIdentityAccountDeleter,
    key: &str,
    operation: Uuid,
) -> Result<(), IdentityErasureConformanceError> {
    let client = Client { adapter, routes };
    adapter.run_worker().await.map_err(failed)?;
    let completed = client.status(subject, operation).await?;
    require(
        completed.status == 200
            && completed.body["status"] == "completed"
            && completed.body["completedAt"].is_string(),
        "worker must complete the operation",
    )?;
    require(
        fake.calls() == [subject, subject],
        "worker must call the registered identity deleter",
    )?;
    let replay = client.erase(subject, key).await?;
    require(
        replay.status == 200 && replay.body == completed.body,
        "completed replay must return the stored receipt",
    )?;
    require(
        client.erase(subject, key).await? == replay,
        "completion timestamp must remain stable",
    )?;
    let snapshot = adapter.snapshot(subject).await.map_err(failed)?;
    require(
        snapshot.product_rows == 0
            && snapshot.identity_jobs == 0
            && snapshot.raw_subject_rows == 0
            && snapshot.fenced,
        "completion must remove all raw subjects and preserve the fence",
    )?;
    Ok(())
}

async fn check_key_of_another_subject<A: IdentityErasureAdapter>(
    adapter: &A,
    routes: &IdentityErasureRoutes,
    foreign_subject: &str,
    key: &str,
    operation: Uuid,
) -> Result<(), IdentityErasureConformanceError> {
    let client = Client { adapter, routes };
    let own = client.erase(foreign_subject, key).await?;
    require(
        own.status == 200
            && own.body["status"] == "completed"
            && own.body["operationId"]
                .as_str()
                .is_some_and(|id| id != operation.to_string()),
        "a key that another subject used must erase like an unused key",
    )?;
    require(
        client.erase(foreign_subject, key).await? == own,
        "each subject must replay its own receipt of a shared key",
    )
}
