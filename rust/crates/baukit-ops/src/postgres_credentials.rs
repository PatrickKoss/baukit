//! Connect options from [`DatabaseCredentials`], rebuilt when the credentials rotate.

use std::{
    str::FromStr,
    sync::{Mutex, PoisonError},
    time::Duration,
};

use baukit_config::{DatabaseConfig, DatabaseCredentials, LiveSecret, LiveSecretGroup};
use baukit_core::clock::Timestamp;
use baukit_runtime::{LoopSpec, ShutdownToken, supervised_loop};
use baukit_telemetry::{MetricLabel, record_credential_lifetime};
use rustls::{
    crypto::aws_lc_rs,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject as _},
    sign::CertifiedKey,
};
use sqlx::{PgPool, postgres::PgConnectOptions};
use x509_parser::parse_x509_certificate;

use crate::postgres_pool::connect_options;

const LOOP_NAME: &str = "database_credentials";
const REFRESH_INTERVAL: Duration = Duration::from_secs(5);
const CLIENT_CERTIFICATE: MetricLabel = MetricLabel::fixed("DATABASE_CLIENT_CERTIFICATE");

/// Keeps `pool` on the current credentials of `database` until `shutdown` is triggered or the
/// pool closes.
///
/// The process that owns the pool runs this in a [`baukit_runtime::TaskSupervisor`] with the
/// `database` that built the pool, next to [`baukit_runtime::reload_secrets`], which reads the
/// files. Within 5 seconds of a reload the pool gets new options from [`connect_options`], and they
/// replace any the caller changed by hand. Open connections stay until `max_lifetime` ends them.
///
/// When the new credentials make no valid options, for example because a key does not belong to
/// its certificate, the pool keeps the old ones and one `warn` line says why. The loop's heartbeat
/// `background_loop_last_success_timestamp_seconds{loop="database_credentials"}` continues, because
/// the loop itself works.
///
/// ```no_run
/// use baukit_config::DatabaseConfig;
/// use baukit_ops::refresh_credentials;
/// use baukit_runtime::{RestartPolicy, ShutdownToken, TaskSupervisor};
///
/// # fn run(pool: sqlx::PgPool, database: DatabaseConfig, shutdown: ShutdownToken, mut tasks: TaskSupervisor) {
/// tasks.spawn("database-credentials", RestartPolicy::Restart { max_restarts: 3 }, move || {
///     let (pool, database, shutdown) = (pool.clone(), database.clone(), shutdown.child_token());
///     async move { refresh_credentials(&pool, &database, &shutdown).await }
/// });
/// # }
/// ```
pub async fn refresh_credentials(
    pool: &PgPool,
    database: &DatabaseConfig,
    shutdown: &ShutdownToken,
) {
    let spec = match LoopSpec::new(LOOP_NAME, REFRESH_INTERVAL) {
        Ok(spec) => spec,
        Err(error) => {
            tracing::error!(%error, "database credentials are not refreshed");
            return;
        }
    };
    let handled = Mutex::new(None);
    tokio::select! {
        () = pool.close_event() => {}
        () = supervised_loop(spec, shutdown, || async {
            refresh_once(pool, database, &mut handled.lock().unwrap_or_else(PoisonError::into_inner))
        }) => {}
    }
}

fn refresh_once(
    pool: &PgPool,
    database: &DatabaseConfig,
    handled: &mut Option<u64>,
) -> Result<(), sqlx::Error> {
    let generation = LoginSource::new(database)?.generation();
    if *handled == Some(generation) {
        return Ok(());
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
    *handled = Some(generation);
    Ok(())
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
