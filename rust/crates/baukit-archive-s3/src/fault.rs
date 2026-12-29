use std::{error::Error, sync::Arc};

use baukit_audit::ArchiveError;
use baukit_egress::EgressError;
use http::StatusCode;
use thiserror::Error;

const MAX_CODE_LEN: usize = 64;
const NO_SUCH_KEY: &str = "NoSuchKey";
const REQUEST_TIMEOUT: &str = "RequestTimeout";
const REQUEST_TIME_TOO_SKEWED: &str = "RequestTimeTooSkewed";

/// Why a request to the bucket failed: the cause inside an [`ArchiveError`].
///
/// It keeps the status and the S3 error code of an answer and drops its body, because S3 repeats the
/// signed request in it.
#[derive(Clone, Debug, Error)]
#[non_exhaustive]
pub enum S3Fault {
    /// The store answered with a status outside `2xx`.
    #[error("the store answered with status {status} and code {}", code.as_deref().unwrap_or("none"))]
    Answer {
        /// The HTTP status.
        status: StatusCode,
        /// The S3 error code, such as `NoSuchBucket`, when the answer had a readable one.
        code: Option<String>,
    },
    /// No complete answer arrived, or `baukit-egress` refused the request.
    #[error("the request to the store failed")]
    Request(#[source] Arc<EgressError>),
    /// The store answered with `2xx`, but not as S3 does.
    #[error("the answer of the store is not a valid S3 answer")]
    Malformed,
}

impl From<EgressError> for S3Fault {
    fn from(error: EgressError) -> Self {
        match error {
            EgressError::Status { status, body, .. } => Self::Answer {
                status,
                code: body.and_then(|body| error_code(body.bytes())),
            },
            other => Self::Request(Arc::new(other)),
        }
    }
}

impl S3Fault {
    /// Finds the fault that the connector put below an `object_store` error. Without one, the request
    /// succeeded and `object_store` refused the answer.
    pub(crate) fn of(error: &object_store::Error) -> Self {
        let mut cause: Option<&(dyn Error + 'static)> = Some(error);
        while let Some(current) = cause {
            if let Some(fault) = current.downcast_ref::<Self>() {
                return fault.clone();
            }
            cause = current.source();
        }
        Self::Malformed
    }

    pub(crate) fn from_error_body(status: StatusCode, body: &[u8]) -> Option<Self> {
        let text = std::str::from_utf8(body).ok()?;
        if !text.contains("<Error>") {
            return None;
        }
        let code = error_code(body)?;
        Some(Self::Answer {
            status,
            code: Some(code),
        })
    }

    pub(crate) fn into_archive_error(self) -> ArchiveError {
        match &self {
            Self::Answer { status, code } => match (*status, code.as_deref()) {
                (StatusCode::NOT_FOUND, Some(NO_SUCH_KEY)) => ArchiveError::NotFound,
                (StatusCode::PRECONDITION_FAILED, _) => ArchiveError::AlreadyExists,
                (StatusCode::RANGE_NOT_SATISFIABLE, _) => ArchiveError::OutOfRange,
                (StatusCode::FORBIDDEN, Some(REQUEST_TIME_TOO_SKEWED)) => {
                    ArchiveError::Unavailable(Box::new(self))
                }
                (StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN, _) => {
                    ArchiveError::Denied(Box::new(self))
                }
                (status, code) if is_temporary(status, code) => {
                    ArchiveError::Unavailable(Box::new(self))
                }
                _ => ArchiveError::Unexpected(Box::new(self)),
            },
            Self::Request(error) if error.is_retryable() => {
                ArchiveError::Unavailable(Box::new(self))
            }
            Self::Request(_) | Self::Malformed => ArchiveError::Unexpected(Box::new(self)),
        }
    }
}

/// S3 answers `409` to a write that raced another request on the same key, stores nothing and asks for
/// a retry: <https://docs.aws.amazon.com/AmazonS3/latest/API/API_PutObject.html>.
fn is_temporary(status: StatusCode, code: Option<&str>) -> bool {
    let answered_for_good = status == StatusCode::NOT_IMPLEMENTED;
    let error_in_success = status.is_success();
    error_in_success
        || (status.is_server_error() && !answered_for_good)
        || matches!(
            status,
            StatusCode::REQUEST_TIMEOUT | StatusCode::CONFLICT | StatusCode::TOO_MANY_REQUESTS
        )
        || code == Some(REQUEST_TIMEOUT)
}

fn error_code(body: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(body);
    let (_, rest) = text.split_once("<Code>")?;
    let (code, _) = rest.split_once("</Code>")?;
    let plain = code.len() <= MAX_CODE_LEN && code.bytes().all(|byte| byte.is_ascii_alphanumeric());
    (plain && !code.is_empty()).then(|| code.to_owned())
}
