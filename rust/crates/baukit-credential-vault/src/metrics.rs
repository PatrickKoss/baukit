//! Operation counter. Labels name the operation and its outcome, never a scope, field or value.

use crate::CredentialVaultError;

/// Counter of cipher operations by `op` and `outcome`.
pub const CREDENTIAL_VAULT_OPERATIONS_TOTAL: &str = "credential_vault_operations_total";

/// A cipher operation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Operation {
    Encrypt,
    Decrypt,
    Seal,
    Open,
}

impl Operation {
    const ALL: [Self; 4] = [Self::Encrypt, Self::Decrypt, Self::Seal, Self::Open];

    const fn as_str(self) -> &'static str {
        match self {
            Self::Encrypt => "encrypt",
            Self::Decrypt => "decrypt",
            Self::Seal => "seal",
            Self::Open => "open",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Outcome {
    Success,
    NotFound,
    DecryptionFailed,
    InvalidConfiguration,
    Storage,
}

impl Outcome {
    const CIPHER: [Self; 4] = [
        Self::Success,
        Self::NotFound,
        Self::DecryptionFailed,
        Self::InvalidConfiguration,
    ];

    const fn of<T>(result: &Result<T, CredentialVaultError>) -> Self {
        match result {
            Ok(_) => Self::Success,
            Err(CredentialVaultError::NotFound) => Self::NotFound,
            Err(CredentialVaultError::DecryptionFailed) => Self::DecryptionFailed,
            Err(CredentialVaultError::InvalidConfiguration) => Self::InvalidConfiguration,
            Err(CredentialVaultError::Storage(_)) => Self::Storage,
        }
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::NotFound => "not_found",
            Self::DecryptionFailed => "decryption_failed",
            Self::InvalidConfiguration => "invalid_configuration",
            Self::Storage => "storage",
        }
    }
}

/// Registers every `op` and `outcome` pair at zero.
pub(crate) fn describe() {
    metrics::describe_counter!(
        CREDENTIAL_VAULT_OPERATIONS_TOTAL,
        "Credential vault cipher operations by operation and outcome"
    );
    for op in Operation::ALL {
        for outcome in Outcome::CIPHER {
            metrics::counter!(CREDENTIAL_VAULT_OPERATIONS_TOTAL, "op" => op.as_str(), "outcome" => outcome.as_str())
                .absolute(0);
        }
    }
}

pub(crate) fn observe<T>(
    op: Operation,
    run: impl FnOnce() -> Result<T, CredentialVaultError>,
) -> Result<T, CredentialVaultError> {
    let result = run();
    let outcome = Outcome::of(&result);
    metrics::counter!(CREDENTIAL_VAULT_OPERATIONS_TOTAL, "op" => op.as_str(), "outcome" => outcome.as_str())
        .increment(1);
    if result.is_err() {
        tracing::warn!(
            op = op.as_str(),
            outcome = outcome.as_str(),
            "credential vault operation failed"
        );
    } else {
        tracing::debug!(
            op = op.as_str(),
            outcome = outcome.as_str(),
            "credential vault operation"
        );
    }
    result
}

/// Runs [`describe`] once per process.
pub(crate) fn describe_once() {
    static DESCRIBED: std::sync::Once = std::sync::Once::new();
    DESCRIBED.call_once(describe);
}
