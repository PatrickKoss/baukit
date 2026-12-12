//! What the store needs to open a connection, and the TLS files it names.

use std::{
    fmt,
    path::{Path, PathBuf},
};

use redis::TlsCertificates;
use rustls::{
    crypto::{CryptoProvider, aws_lc_rs},
    pki_types::{CertificateDer, pem::PemObject as _},
};

use super::configuration_error;
use crate::RateLimitStoreError;

/// Where Redis is and how to verify it.
///
/// A plain URL converts into settings without a CA file, so every connect
/// function of [`RedisRateLimitStore`](crate::RedisRateLimitStore) also takes
/// a `&str`.
#[derive(Clone)]
pub struct RedisConnectionSettings {
    url: String,
    tls: RedisTlsFiles,
}

impl RedisConnectionSettings {
    /// Uses `url` and, for a TLS URL, the bundled Mozilla root certificates.
    #[must_use]
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            tls: RedisTlsFiles::default(),
        }
    }

    /// Trusts only the PEM certificates in `path` instead of the bundled roots.
    ///
    /// Every new connection attempt reads the file again. Connecting fails when
    /// the file has no certificate, or when the URL is not a `rediss://` or
    /// `rediss+sentinel://` URL.
    #[must_use]
    pub fn with_ca_file(mut self, path: impl Into<PathBuf>) -> Self {
        self.tls.ca_file = Some(path.into());
        self
    }

    pub(super) fn url(&self) -> &str {
        &self.url
    }

    pub(super) fn tls(&self) -> &RedisTlsFiles {
        &self.tls
    }
}

impl fmt::Debug for RedisConnectionSettings {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RedisConnectionSettings")
            .field("url", &"[redacted]")
            .field("tls", &self.tls)
            .finish()
    }
}

impl From<&str> for RedisConnectionSettings {
    fn from(url: &str) -> Self {
        Self::new(url)
    }
}

impl From<&String> for RedisConnectionSettings {
    fn from(url: &String) -> Self {
        Self::new(url)
    }
}

impl From<String> for RedisConnectionSettings {
    fn from(url: String) -> Self {
        Self::new(url)
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct RedisTlsFiles {
    ca_file: Option<PathBuf>,
}

impl RedisTlsFiles {
    pub(super) fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Reads the files and makes sure rustls has a crypto provider for the handshake.
    pub(super) async fn load(&self) -> Result<TlsCertificates, RateLimitStoreError> {
        ensure_crypto_provider();
        let root_cert = match &self.ca_file {
            Some(path) => Some(read_ca_file(path).await?),
            None => None,
        };
        Ok(TlsCertificates {
            client_tls: None,
            root_cert,
        })
    }
}

async fn read_ca_file(path: &Path) -> Result<Vec<u8>, RateLimitStoreError> {
    let invalid = |reason: String| {
        configuration_error(format!(
            "cannot use Redis CA file {}: {reason}",
            path.display()
        ))
    };
    let pem = tokio::fs::read(path)
        .await
        .map_err(|error| invalid(error.to_string()))?;
    let certificates = CertificateDer::pem_slice_iter(&pem)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| invalid(error.to_string()))?;
    if certificates.is_empty() {
        return Err(invalid("it contains no PEM certificate".to_owned()));
    }
    Ok(pem)
}

/// Installs aws-lc-rs unless the process already chose a provider.
///
/// The `redis` crate builds its rustls configuration from the process default,
/// and rustls panics when there is none and the build enables two providers.
fn ensure_crypto_provider() {
    if CryptoProvider::get_default().is_none() {
        let _lost_race = aws_lc_rs::default_provider().install_default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_hides_the_url() {
        let settings = RedisConnectionSettings::new("rediss://user:s3cret@redis.internal/");
        assert!(!format!("{settings:?}").contains("s3cret"));
    }

    #[tokio::test]
    async fn ca_file_without_a_certificate_is_refused() {
        let file = tempfile::NamedTempFile::new().expect("temporary file");
        let settings =
            RedisConnectionSettings::new("rediss://localhost/").with_ca_file(file.path());

        let error = settings
            .tls()
            .load()
            .await
            .err()
            .expect("an empty CA file trusts nobody");

        assert!(error.to_string().contains("no PEM certificate"), "{error}");
    }

    #[tokio::test]
    async fn loading_tls_files_leaves_a_process_crypto_provider() {
        RedisTlsFiles::default()
            .load()
            .await
            .expect("bundled roots");

        assert!(CryptoProvider::get_default().is_some());
    }
}
