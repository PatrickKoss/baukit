use std::time::Duration;

use baukit_credential_vault::CredentialVaultError;
use baukit_http::RetryClass;

use super::store::RenewalStoreError;
use crate::{ConnectionHealth, ConnectorError};

/// Why a connection has no usable access token.
#[derive(Debug, thiserror::Error)]
pub enum RenewalError {
    /// The provider refused the refresh token, or there is none. The owner has to connect again.
    #[error("the owner has to connect again")]
    NeedsReconnect,
    /// The owner removed the connection, or the owner is gone.
    #[error("the connection does not exist")]
    Disconnected,
    /// The provider gave no tokens and may be asked again after this time.
    #[error("the provider gave no new token, try again in {} s", retry_after.as_secs())]
    TryLater {
        /// What is left of the pause.
        retry_after: Duration,
    },
    /// The provider refuses this service, for example its client secret. The operator has to act.
    #[error("the provider refuses the configuration of this service")]
    Misconfigured {
        /// The next request goes out after this time.
        retry_after: Duration,
    },
    /// Another renewal of this connection still runs.
    #[error("another renewal of this connection still runs")]
    InProgress,
    /// The process stops and starts no renewal.
    #[error("the process stops")]
    ShuttingDown,
    /// The vault failed.
    #[error("credential vault: {0}")]
    Vault(#[from] CredentialVaultError),
    /// The renewal store failed, so no request went out.
    #[error(transparent)]
    Store(#[from] RenewalStoreError),
}

/// The wait that a job gets when no better one is known.
const SOON: Duration = Duration::from_secs(5);

impl RenewalError {
    /// A stable code for logs, metrics and [`ConnectionStatus`](crate::ConnectionStatus).
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::NeedsReconnect => "token_refused",
            Self::Disconnected => "disconnected",
            Self::TryLater { .. } => "token_renewal_later",
            Self::Misconfigured { .. } => "token_client_refused",
            Self::InProgress => "token_renewal_in_progress",
            Self::ShuttingDown => "shutting_down",
            Self::Vault(_) => "credential_vault",
            Self::Store(_) => "token_renewal_store",
        }
    }

    /// How a job reacts. Only [`Self::NeedsReconnect`] is [`RetryClass::Revoked`].
    ///
    /// [`Self::Misconfigured`] is retryable, because the operator repairs it without the owner.
    #[must_use]
    pub const fn class(&self) -> RetryClass {
        match self {
            Self::NeedsReconnect => RetryClass::Revoked,
            Self::Disconnected
            | Self::Vault(
                CredentialVaultError::DecryptionFailed | CredentialVaultError::InvalidConfiguration,
            ) => RetryClass::Permanent,
            Self::TryLater { retry_after } | Self::Misconfigured { retry_after } => {
                RetryClass::RetryAfter(*retry_after)
            }
            Self::InProgress | Self::ShuttingDown => RetryClass::RetryAfter(SOON),
            Self::Vault(_) | Self::Store(_) => RetryClass::Unavailable,
        }
    }

    /// The health to show for the connection.
    #[must_use]
    pub const fn health(&self) -> ConnectionHealth {
        ConnectionHealth::after_failure(self.class())
    }
}

impl From<&RenewalError> for ConnectorError {
    fn from(error: &RenewalError) -> Self {
        Self::new(error.code(), error.class())
    }
}
