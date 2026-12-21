//! One failed JWKS fetch as the error of every request that waited for it.

use std::{error::Error, fmt, sync::Arc};

use baukit_egress::EgressError;

use super::VerificationError;

/// Returns `error` again, with the same variant and message.
pub(super) fn repeat(error: &Arc<VerificationError>) -> VerificationError {
    match &**error {
        VerificationError::JwksTimeout => VerificationError::JwksTimeout,
        VerificationError::JwksStatus(status) => VerificationError::JwksStatus(*status),
        VerificationError::InvalidJwksDocument(cause) => {
            VerificationError::InvalidJwksDocument(serde::de::Error::custom(cause))
        }
        VerificationError::JwksRequest(cause) => {
            VerificationError::JwksRequest(Box::new(repeat_egress(cause, error)))
        }
        _ => VerificationError::Unavailable,
    }
}

fn repeat_egress(cause: &EgressError, error: &Arc<VerificationError>) -> EgressError {
    match cause {
        EgressError::Destination(rejection) => EgressError::Destination(*rejection),
        EgressError::BlockedAddress => EgressError::BlockedAddress,
        EgressError::Resolve => EgressError::Resolve,
        EgressError::Timeout => EgressError::Timeout,
        EgressError::Transport(_) => {
            EgressError::Transport(Box::new(SharedTransport(Arc::clone(error))))
        }
        EgressError::Status {
            status,
            class,
            body,
            headers,
        } => EgressError::Status {
            status: *status,
            class: *class,
            body: body.clone(),
            headers: headers.clone(),
        },
        EgressError::CircuitOpen { retry_after } => EgressError::CircuitOpen {
            retry_after: *retry_after,
        },
        EgressError::Saturated => EgressError::Saturated,
        EgressError::Unrecorded { method, reason } => EgressError::Unrecorded {
            method: method.clone(),
            reason: *reason,
        },
        EgressError::ResponseTooLarge { limit } => EgressError::ResponseTooLarge { limit: *limit },
    }
}

/// The transport error inside a shared [`VerificationError::JwksRequest`].
#[derive(Debug)]
struct SharedTransport(Arc<VerificationError>);

impl SharedTransport {
    fn cause(&self) -> Option<&(dyn Error + 'static)> {
        self.0.source()?.source()
    }
}

impl fmt::Display for SharedTransport {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.cause() {
            Some(cause) => write!(formatter, "{cause}"),
            None => write!(formatter, "{}", self.0),
        }
    }
}

impl Error for SharedTransport {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        self.cause()?.source()
    }
}

#[cfg(test)]
mod tests {
    use baukit_resilience::startup::ErrorChain;

    use super::*;

    #[test]
    fn a_repeated_error_keeps_its_message_chain_and_classification() {
        let document = serde_json::from_str::<u8>("{").expect_err("invalid");
        let refused = std::io::Error::other(std::io::Error::other("refused"));
        let egress = [
            EgressError::BlockedAddress,
            EgressError::Resolve,
            EgressError::Timeout,
            EgressError::Transport(Box::new(refused)),
            EgressError::Saturated,
            EgressError::ResponseTooLarge { limit: 7 },
        ];
        let errors = egress
            .into_iter()
            .map(|error| VerificationError::JwksRequest(Box::new(error)))
            .chain([
                VerificationError::JwksTimeout,
                VerificationError::JwksStatus(reqwest::StatusCode::NOT_FOUND),
                VerificationError::InvalidJwksDocument(document),
            ]);
        for error in errors {
            let error = Arc::new(error);
            let again = repeat(&error);
            assert_eq!(
                std::mem::discriminant(&again),
                std::mem::discriminant(&*error)
            );
            assert_eq!(
                ErrorChain(&again).to_string(),
                ErrorChain(&*error).to_string()
            );
            assert_eq!(again.is_unavailable(), error.is_unavailable());
            assert_eq!(again.is_misconfigured(), error.is_misconfigured());
        }
    }
}
