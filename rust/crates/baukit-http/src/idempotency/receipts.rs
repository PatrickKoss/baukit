use std::{error::Error as StdError, fmt, future::Future};

use aws_lc_rs::digest::{Context, SHA256};
use axum::http::StatusCode;
use jiff::{SignedDuration, Timestamp};
use thiserror::Error;

use super::{IdempotencyError, IdempotencyKey};

const DIGEST_BYTES: usize = 32;
const KEY_DOMAIN: &str = "baukit idempotency key v1";
const FINGERPRINT_DOMAIN: &str = "baukit idempotency fingerprint v1";
const DEFAULT_ANSWER_RETENTION: SignedDuration = SignedDuration::from_hours(24);
const DEFAULT_REFUSAL_RETENTION: SignedDuration = SignedDuration::from_hours(30 * 24);

/// How long a receipt answers a repeat, and how long it refuses the key afterwards.
///
/// The default keeps the answer for 24 hours and refuses the key for 30 more days. A client must
/// stop using a key before both are over. After that the server no longer knows the key, and a late
/// retry applies the effect again.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReceiptRetention {
    answer: SignedDuration,
    refusal: SignedDuration,
}

impl ReceiptRetention {
    /// Keeps the answer for `answer` and then refuses the key for `refusal`. A negative duration
    /// counts as zero.
    #[must_use]
    pub fn new(answer: SignedDuration, refusal: SignedDuration) -> Self {
        Self {
            answer: answer.max(SignedDuration::ZERO),
            refusal: refusal.max(SignedDuration::ZERO),
        }
    }

    pub(super) fn deadlines(self, now: Timestamp) -> Deadlines {
        let after = |start: Timestamp, wait| start.checked_add(wait).unwrap_or(Timestamp::MAX);
        let expires_at = after(now, self.answer);
        Deadlines {
            expires_at,
            forget_at: after(expires_at, self.refusal),
        }
    }
}

impl Default for ReceiptRetention {
    fn default() -> Self {
        Self::new(DEFAULT_ANSWER_RETENTION, DEFAULT_REFUSAL_RETENTION)
    }
}

#[derive(Clone, Copy)]
pub(super) struct Deadlines {
    pub(super) expires_at: Timestamp,
    pub(super) forget_at: Timestamp,
}

/// The row a receipt lives in.
#[derive(Clone, Eq, Hash, PartialEq)]
pub(super) struct ReceiptId {
    pub(super) owner: String,
    pub(super) operation: String,
    pub(super) key_digest: [u8; DIGEST_BYTES],
}

/// One keyed request as a receipt store sees it: whose it is, and digests of its key and its body.
///
/// `Debug` shows only the operation.
#[derive(Clone)]
pub struct ReceiptRequest {
    pub(super) id: ReceiptId,
    pub(super) fingerprint: [u8; DIGEST_BYTES],
}

impl ReceiptRequest {
    /// Describes a request of `owner` for `operation`.
    ///
    /// `owner` is the caller the route acts for, such as the user id, in at most 255 characters.
    /// `operation` is a stable product name such as `create_note`, in at most 128 characters.
    /// `canonical_body` holds the target and the parsed, normalized body, so that the same request
    /// always gives the same bytes.
    ///
    /// The fingerprint covers the key as well as the body. Someone who reads the table cannot test
    /// guesses of a short body without the key, as long as clients send random keys.
    #[must_use]
    pub fn new(
        owner: &str,
        operation: &str,
        key: &IdempotencyKey<'_>,
        canonical_body: &[u8],
    ) -> Self {
        let scope = [
            owner.as_bytes(),
            operation.as_bytes(),
            key.as_str().as_bytes(),
        ];
        let [owner_part, operation_part, key_part] = scope;
        Self {
            id: ReceiptId {
                owner: owner.to_owned(),
                operation: operation.to_owned(),
                key_digest: digest(KEY_DOMAIN, &scope),
            },
            fingerprint: digest(
                FINGERPRINT_DOMAIN,
                &[owner_part, operation_part, key_part, canonical_body],
            ),
        }
    }
}

impl fmt::Debug for ReceiptRequest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ReceiptRequest")
            .field("operation", &self.id.operation)
            .finish_non_exhaustive()
    }
}

fn digest(domain: &str, parts: &[&[u8]]) -> [u8; DIGEST_BYTES] {
    let mut context = Context::new(&SHA256);
    context.update(domain.as_bytes());
    for part in parts {
        context.update(&u64::try_from(part.len()).unwrap_or(u64::MAX).to_be_bytes());
        context.update(part);
    }
    let mut bytes = [0; DIGEST_BYTES];
    bytes.copy_from_slice(context.finish().as_ref());
    bytes
}

/// The answer of a committed mutation. A repeat gets the same status and the same bytes.
///
/// The store does not read `body`. Encrypt it first when the answer holds a one-time secret that is
/// stored nowhere else in plain text. `Debug` hides it.
#[derive(Clone, Eq, PartialEq)]
pub struct StoredAnswer {
    status: StatusCode,
    body: Vec<u8>,
}

impl StoredAnswer {
    /// Creates the answer of a mutation that commits.
    ///
    /// # Errors
    ///
    /// [`NotASuccess`] for a status outside 2xx. A rejected request rolls back and leaves no
    /// receipt, so that the next send of the key runs.
    pub fn new(status: StatusCode, body: Vec<u8>) -> Result<Self, NotASuccess> {
        if status.is_success() {
            Ok(Self { status, body })
        } else {
            Err(NotASuccess(status))
        }
    }

    /// The status of the first answer.
    #[must_use]
    pub const fn status(&self) -> StatusCode {
        self.status
    }

    /// The body of the first answer.
    #[must_use]
    pub fn body(&self) -> &[u8] {
        &self.body
    }

    /// The body of the first answer, without a copy.
    #[must_use]
    pub fn into_body(self) -> Vec<u8> {
        self.body
    }
}

impl fmt::Debug for StoredAnswer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("StoredAnswer")
            .field("status", &self.status)
            .field("body_bytes", &self.body.len())
            .finish()
    }
}

/// A status that a receipt cannot hold, because its request did not commit.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
#[error("a receipt holds only 2xx answers, not {0}")]
pub struct NotASuccess(StatusCode);

/// The right to apply the effect of one key in the transaction that claimed it.
///
/// Pass it to [`IdempotencyReceipts::finish`] with the answer. A transaction with a claim that is not
/// finished cannot commit.
#[derive(Debug)]
#[must_use = "a transaction with an unfinished claim cannot commit"]
pub struct ReceiptClaim {
    pub(super) request: ReceiptRequest,
}

/// What a handler does with a claimed key.
#[derive(Debug)]
#[must_use = "only a fresh key may apply the effect"]
pub enum Claimed {
    /// No committed request used the key. Apply the effect, then finish the claim.
    Fresh(ReceiptClaim),
    /// An earlier request with this key committed. Answer with this and apply nothing.
    Replay(StoredAnswer),
}

/// Why a claim gave neither a fresh key nor an answer.
#[derive(Debug, Error)]
pub enum ClaimError<E: StdError + 'static> {
    /// The key cannot run. Send the error to the client. The transaction stays usable.
    #[error(transparent)]
    Refused(#[from] IdempotencyError),
    /// The store failed.
    #[error("the receipt store failed")]
    Store(#[source] E),
}

/// Stores the answer of each keyed mutation in the transaction that applies its effect.
///
/// ```
/// use baukit_http::{ClaimError, Claimed, IdempotencyReceipts, ReceiptRequest, StoredAnswer};
/// use jiff::Timestamp;
///
/// async fn create_note<R: IdempotencyReceipts>(
///     receipts: &R,
///     transaction: &mut R::Connection,
///     request: &ReceiptRequest,
/// ) -> Result<StoredAnswer, ClaimError<R::Error>> {
///     let claim = match receipts.claim(transaction, request, Timestamp::now()).await? {
///         Claimed::Replay(answer) => return Ok(answer),
///         Claimed::Fresh(claim) => claim,
///     };
///     let answer = insert_the_note(transaction).await;
///     receipts
///         .finish(transaction, claim, &answer)
///         .await
///         .map_err(ClaimError::Store)?;
///     Ok(answer)
/// }
/// # async fn insert_the_note<C>(_: &mut C) -> StoredAnswer {
/// #     StoredAnswer::new(axum::http::StatusCode::CREATED, Vec::new()).expect("201 is a success")
/// # }
/// ```
///
/// The caller opens the transaction and commits it. A handler that rejects the request after the
/// claim rolls back, which also removes the claim.
pub trait IdempotencyReceipts: Send + Sync {
    /// The open transaction that also holds the effect.
    type Connection: Send;
    /// The failure of the store.
    type Error: StdError + Send + Sync + 'static;

    /// Claims the key of `request`, or returns what an earlier request with it answered.
    ///
    /// `now` decides whether a receipt expired and when a new one will.
    ///
    /// # Errors
    ///
    /// [`ClaimError::Refused`] with [`IdempotencyError::Reused`] when the key belongs to another
    /// request, [`IdempotencyError::InProgress`] when its first request still runs, and
    /// [`IdempotencyError::Expired`] when its answer is gone. [`ClaimError::Store`] when the store
    /// fails.
    fn claim(
        &self,
        connection: &mut Self::Connection,
        request: &ReceiptRequest,
        now: Timestamp,
    ) -> impl Future<Output = Result<Claimed, ClaimError<Self::Error>>> + Send;

    /// Stores the answer of a claimed key.
    ///
    /// # Errors
    ///
    /// The failure of the store, also when `connection` is not the transaction of the claim.
    fn finish(
        &self,
        connection: &mut Self::Connection,
        claim: ReceiptClaim,
        answer: &StoredAnswer,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send;
}

/// A committed receipt as a store read it.
pub(super) struct Found {
    pub(super) fingerprint_matches: bool,
    pub(super) finished: bool,
    pub(super) expires_at: Timestamp,
    pub(super) answer: Option<StoredAnswer>,
}

impl Found {
    pub(super) fn replay(self, now: Timestamp) -> Result<Claimed, IdempotencyError> {
        if !self.fingerprint_matches {
            return Err(IdempotencyError::Reused);
        }
        if !self.finished {
            return Err(IdempotencyError::InProgress);
        }
        self.answer
            .filter(|_| now < self.expires_at)
            .map(Claimed::Replay)
            .ok_or(IdempotencyError::Expired)
    }
}
