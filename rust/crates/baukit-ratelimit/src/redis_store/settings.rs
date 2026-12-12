//! What the store needs to open a connection, read again for each one.

use std::{
    fmt,
    path::{Path, PathBuf},
};

use baukit_config::{LiveSecret, LiveSecretGroup, RedisCredentials, Secret};
use redis::TlsCertificates;
use rustls::{
    crypto::{CryptoProvider, aws_lc_rs},
    pki_types::{CertificateDer, pem::PemObject as _},
};

use super::{client_certificate::ClientCertificate, configuration_error};
use crate::RateLimitStoreError;

/// Where Redis is, how to log in and how to verify it.
///
/// A plain URL converts into settings that never change, so every connect
/// function of [`RedisRateLimitStore`](crate::RedisRateLimitStore) also takes
/// a `&str`.
#[derive(Clone)]
pub struct RedisConnectionSettings {
    url: LiveSecret,
    credentials: RedisCredentials,
    ca_file: Option<PathBuf>,
}

impl RedisConnectionSettings {
    /// Uses `url` and, for a TLS URL, the bundled Mozilla root certificates.
    #[must_use]
    pub fn new(url: impl Into<String>) -> Self {
        Self::from(LiveSecret::fixed(Secret::new(url.into())))
    }

    /// Logs in with `credentials` instead of the user part of the URL.
    ///
    /// The store reconnects when one of them changes. They must come from the
    /// same loaded configuration as the URL, or be fixed values.
    #[must_use]
    pub fn with_credentials(mut self, credentials: RedisCredentials) -> Self {
        self.credentials = credentials;
        self
    }

    /// Trusts only the PEM certificates in `path` instead of the bundled roots.
    ///
    /// The store reconnects when the file changes. Connecting fails when the
    /// file has no certificate, or when the URL is not a `rediss://` or
    /// `rediss+sentinel://` URL.
    #[must_use]
    pub fn with_ca_file(mut self, path: impl Into<PathBuf>) -> Self {
        self.ca_file = Some(path.into());
        self
    }

    /// Number of the reload that last changed the URL or the credentials.
    pub(super) fn generation(&self) -> u64 {
        let generation = |secret: &LiveSecret| secret.current().generation();
        let credentials = match &self.credentials {
            RedisCredentials::Url => 0,
            RedisCredentials::Password { username, password } => {
                generation(username).max(generation(password))
            }
            RedisCredentials::ClientCertificate {
                username,
                cert,
                key,
            } => generation(username)
                .max(generation(cert))
                .max(generation(key)),
        };
        generation(&self.url).max(credentials)
    }

    /// Reads everything a new connection needs, from one reload and with the CA file as it is now.
    pub(super) async fn view(&self) -> Result<SettingsView, RateLimitStoreError> {
        let ca = match &self.ca_file {
            Some(path) => Some(read_ca_file(path).await?),
            None => None,
        };
        let (url, login, generation) = match &self.credentials {
            RedisCredentials::Url => {
                let url = self.url.current();
                (url.expose().to_owned(), Login::Url, url.generation())
            }
            RedisCredentials::Password { username, password } => {
                let secrets = group([&self.url, username, password])?.current();
                let [url, username, password] = secrets.expose();
                let login = Login::Password {
                    username: username.to_owned(),
                    password: password.to_owned(),
                };
                (url.to_owned(), login, secrets.generation())
            }
            RedisCredentials::ClientCertificate {
                username,
                cert,
                key,
            } => {
                let secrets = group([&self.url, username, cert, key])?.current();
                let [url, username, cert, key] = secrets.expose();
                let certificate = ClientCertificate::new(username, cert, key)?;
                (
                    url.to_owned(),
                    Login::ClientCertificate(certificate),
                    secrets.generation(),
                )
            }
        };
        Ok(SettingsView {
            url,
            login,
            version: SettingsVersion { generation, ca },
        })
    }
}

fn group<const N: usize>(
    secrets: [&LiveSecret; N],
) -> Result<LiveSecretGroup<N>, RateLimitStoreError> {
    LiveSecretGroup::new(secrets.map(LiveSecret::clone)).map_err(RateLimitStoreError::new)
}

impl fmt::Debug for RedisConnectionSettings {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RedisConnectionSettings")
            .field("url", &self.url)
            .field("credentials", &self.credentials)
            .field("ca_file", &self.ca_file)
            .finish()
    }
}

impl From<LiveSecret> for RedisConnectionSettings {
    fn from(url: LiveSecret) -> Self {
        Self {
            url,
            credentials: RedisCredentials::Url,
            ca_file: None,
        }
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

/// The values of [`RedisConnectionSettings`] at one point in time.
pub(super) struct SettingsView {
    pub(super) url: String,
    pub(super) login: Login,
    pub(super) version: SettingsVersion,
}

pub(super) enum Login {
    Url,
    Password { username: String, password: String },
    ClientCertificate(ClientCertificate),
}

impl Login {
    /// Reports the client certificate that is now in use.
    pub(super) fn record_lifetime(&self) {
        if let Self::ClientCertificate(certificate) = self {
            certificate.record_lifetime();
        }
    }
}

/// Differs when a new connection would use other values.
#[derive(Eq, PartialEq)]
pub(super) struct SettingsVersion {
    generation: u64,
    ca: Option<Vec<u8>>,
}

impl SettingsView {
    pub(super) fn needs_tls(&self) -> bool {
        self.version.ca.is_some() || matches!(self.login, Login::ClientCertificate(_))
    }

    /// Also makes sure rustls has a crypto provider for the handshake.
    pub(super) fn tls_certificates(&self) -> TlsCertificates {
        ensure_crypto_provider();
        TlsCertificates {
            client_tls: match &self.login {
                Login::ClientCertificate(certificate) => Some(certificate.tls_config()),
                Login::Url | Login::Password { .. } => None,
            },
            root_cert: self.version.ca.clone(),
        }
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
mod tests;
