use std::{io, path::Path};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use baukit_core::clock::Timestamp;
use jiff::SignedDuration;
use serde::Deserialize;
use zeroize::Zeroizing;

use super::ClientAuthError;

/// A JWT from a file. Nothing here checks its signature: the authorization server does.
pub(super) struct Assertion {
    token: Zeroizing<String>,
    unverified_expiry: Timestamp,
}

impl Assertion {
    pub(super) async fn read(path: &Path) -> Result<Self, ClientAuthError> {
        let content = read_published(path)
            .await
            .map(Zeroizing::new)
            .map_err(|error| ClientAuthError::AssertionFile {
                path: path.to_owned(),
                kind: error.kind(),
            })?;
        let token = Zeroizing::new(content.trim().to_owned());
        let unverified_expiry =
            read_unverified_expiry(&token).ok_or_else(|| ClientAuthError::MalformedAssertion {
                path: path.to_owned(),
            })?;
        Ok(Self {
            token,
            unverified_expiry,
        })
    }

    pub(super) fn expose(&self) -> &str {
        &self.token
    }

    pub(super) const fn unverified_expiry(&self) -> Timestamp {
        self.unverified_expiry
    }
}

/// The kubelet replaces a projected volume by swapping a symlink and then deletes the old
/// directory. A lookup that followed the old link ends in `NotFound`, so it starts over once.
/// The second lookup follows the new link, and its directory stays until the next swap:
/// <https://github.com/kubernetes/kubernetes/blob/v1.34.0/pkg/volume/util/atomic_writer.go>
async fn read_published(path: &Path) -> io::Result<String> {
    match tokio::fs::read_to_string(path).await {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            tokio::fs::read_to_string(path).await
        }
        outcome => outcome,
    }
}

/// Reads the `exp` claim of a JWT without verifying anything about the token.
fn read_unverified_expiry(token: &str) -> Option<Timestamp> {
    #[derive(Deserialize)]
    struct Claims {
        exp: f64,
    }
    let mut segments = token.split('.');
    let (Some(_header), Some(claims), Some(_signature), None) = (
        segments.next(),
        segments.next(),
        segments.next(),
        segments.next(),
    ) else {
        return None;
    };
    let claims = URL_SAFE_NO_PAD.decode(claims).ok()?;
    let Claims { exp } = serde_json::from_slice(&claims).ok()?;
    let since_epoch = SignedDuration::try_from_secs_f64(exp).ok()?;
    Timestamp::from_duration(since_epoch).ok()
}
