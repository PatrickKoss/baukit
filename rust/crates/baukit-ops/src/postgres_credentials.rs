//! Connect options from [`DatabaseCredentials`], rebuilt when the credentials rotate.

use std::{str::FromStr, time::Duration};

use baukit_config::{DatabaseConfig, DatabaseCredentials, LiveSecret, LiveSecretGroup};
use baukit_core::clock::Timestamp;
use baukit_telemetry::{MetricLabel, record_credential_lifetime};
use rustls::{
    crypto::aws_lc_rs,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject as _},
    sign::CertifiedKey,
};
use sqlx::{PgPool, postgres::PgConnectOptions};
use tokio::{
    task::JoinHandle,
    time::{MissedTickBehavior, interval},
};
use tracing::Instrument as _;
use x509_parser::parse_x509_certificate;

use crate::postgres_pool::connect_options;

const REFRESH_INTERVAL: Duration = Duration::from_secs(1);
const CLIENT_CERTIFICATE: MetricLabel = MetricLabel::fixed("DATABASE_CLIENT_CERTIFICATE");

/// Keeps `pool` on the current credentials of `database` until the pool closes.
///
/// The process that owns the pool calls this once, after it connected the pool with the same
/// `database`, and also runs `baukit_runtime::reload_secrets`, which reads the files. Within a
/// second of a reload the pool gets new options from [`connect_options`], and they replace any
/// the caller changed by hand. Open connections stay until `max_lifetime` ends them.
///
/// When the new credentials make no valid options, for example because a key does not belong to
/// its certificate, the pool keeps the old ones and one `warn` line says why.
///
/// The task holds a clone of the pool, so close the pool to end it.
///
/// # Errors
///
/// Returns [`sqlx::Error::Configuration`] when the credentials come from separate configuration
/// loads.
pub fn spawn_credential_refresh(
    pool: PgPool,
    database: &DatabaseConfig,
) -> Result<JoinHandle<()>, sqlx::Error> {
    let login = LoginSource::new(database)?;
    let database = database.clone();
    Ok(tokio::spawn(
        async move {
            tokio::select! {
                () = pool.close_event() => {}
                () = refresh_forever(&pool, &database, &login) => {}
            }
        }
        .in_current_span(),
    ))
}

async fn refresh_forever(pool: &PgPool, database: &DatabaseConfig, login: &LoginSource) {
    let mut ticker = interval(REFRESH_INTERVAL);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut handled = None;
    loop {
        ticker.tick().await;
        let generation = login.generation();
        if handled == Some(generation) {
            continue;
        }
        match connect_options(database) {
            Ok(options) => {
                pool.set_connect_options(options);
                tracing::info!(generation, "new database connections use these credentials");
            }
            Err(error) => tracing::warn!(
                generation,
                %error,
                "database credentials are unusable, new connections use the old ones"
            ),
        }
        handled = Some(generation);
    }
}

/// The secrets of one login, read together so that a reload cannot mix two versions.
pub(crate) enum LoginSource {
    Url(LiveSecret),
    Password(LiveSecretGroup<3>),
    ClientCertificate(LiveSecretGroup<4>),
}

impl LoginSource {
    pub(crate) fn new(database: &DatabaseConfig) -> Result<Self, sqlx::Error> {
        let url = database.url.clone();
        match &database.credentials {
            DatabaseCredentials::Url => Ok(Self::Url(url)),
            DatabaseCredentials::Password { username, password } => {
                LiveSecretGroup::new([url, username.clone(), password.clone()]).map(Self::Password)
            }
            DatabaseCredentials::ClientCertificate {
                username,
                cert,
                key,
            } => LiveSecretGroup::new([url, username.clone(), cert.clone(), key.clone()])
                .map(Self::ClientCertificate),
        }
        .map_err(sqlx::Error::config)
    }

    fn generation(&self) -> u64 {
        match self {
            Self::Url(url) => url.current().generation(),
            Self::Password(login) => login.current().generation(),
            Self::ClientCertificate(login) => login.current().generation(),
        }
    }

    /// Always starts from the URL. A clone of older options would keep their TLS connector, and
    /// with it the old client certificate and CA.
    pub(crate) fn options(&self) -> Result<PgConnectOptions, sqlx::Error> {
        match self {
            Self::Url(url) => PgConnectOptions::from_str(url.current().expose()),
            Self::Password(login) => {
                let login = login.current();
                let [url, username, password] = login.expose();
                Ok(PgConnectOptions::from_str(url)?
                    .username(username)
                    .password(password))
            }
            Self::ClientCertificate(login) => {
                let login = login.current();
                let [url, username, cert, key] = login.expose();
                let options = PgConnectOptions::from_str(url)?
                    .username(username)
                    .ssl_client_cert_from_pem(cert)
                    .ssl_client_key_from_pem(key);
                let (issued_at, expires_at) = certificate_lifetime(cert, key)?;
                record_credential_lifetime(&CLIENT_CERTIFICATE, issued_at, expires_at);
                Ok(options)
            }
        }
    }
}

/// Returns from when until when the client certificate is valid, if `key` belongs to it.
fn certificate_lifetime(cert: &str, key: &str) -> Result<(Timestamp, Timestamp), sqlx::Error> {
    let chain = CertificateDer::pem_slice_iter(cert.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .map_err(sqlx::Error::config)?;
    let leaf = chain.first().cloned().ok_or_else(|| {
        sqlx::Error::Configuration("the client certificate has no PEM block".into())
    })?;
    let key = PrivateKeyDer::from_pem_slice(key.as_bytes()).map_err(sqlx::Error::config)?;
    CertifiedKey::from_der(chain, key, &aws_lc_rs::default_provider())
        .map_err(sqlx::Error::config)?;

    let (_, leaf) = parse_x509_certificate(&leaf).map_err(sqlx::Error::config)?;
    let validity = leaf.validity();
    let at = |second| Timestamp::from_second(second).map_err(sqlx::Error::config);
    Ok((
        at(validity.not_before.timestamp())?,
        at(validity.not_after.timestamp())?,
    ))
}
