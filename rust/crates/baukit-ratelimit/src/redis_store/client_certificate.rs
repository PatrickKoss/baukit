//! Checks the client certificate before it goes to Redis.

use baukit_core::clock::Timestamp;
use baukit_telemetry::{MetricLabel, record_credential_lifetime};
use redis::ClientTlsConfig;
use rustls::pki_types::{CertificateDer, pem::PemObject as _};
use x509_parser::parse_x509_certificate;

use super::configuration_error;
use crate::RateLimitStoreError;

const METRIC_LABEL: MetricLabel = MetricLabel::fixed("REDIS_CLIENT_CERTIFICATE");

pub(super) struct ClientCertificate {
    cert: Vec<u8>,
    key: Vec<u8>,
    valid_from: Timestamp,
    valid_until: Timestamp,
}

impl ClientCertificate {
    /// Refuses a certificate whose common name is not `username`.
    ///
    /// Redis would log it in as another user, or leave the connection on the default user.
    pub(super) fn new(username: &str, cert: &str, key: &str) -> Result<Self, RateLimitStoreError> {
        let invalid = |reason: String| {
            configuration_error(format!("cannot use the Redis client certificate: {reason}"))
        };
        let leaf = CertificateDer::from_pem_slice(cert.as_bytes())
            .map_err(|error| invalid(error.to_string()))?;
        let (_, leaf) =
            parse_x509_certificate(&leaf).map_err(|error| invalid(error.to_string()))?;
        let names_user = leaf
            .subject()
            .iter_common_name()
            .next()
            .and_then(|name| name.as_str().ok())
            .is_some_and(|name| name == username);
        if !names_user {
            return Err(invalid(format!("its common name is not {username}")));
        }
        let at =
            |second| Timestamp::from_second(second).map_err(|error| invalid(error.to_string()));
        let validity = leaf.validity();
        Ok(Self {
            cert: cert.as_bytes().to_vec(),
            key: key.as_bytes().to_vec(),
            valid_from: at(validity.not_before.timestamp())?,
            valid_until: at(validity.not_after.timestamp())?,
        })
    }

    pub(super) fn tls_config(&self) -> ClientTlsConfig {
        ClientTlsConfig {
            client_cert: self.cert.clone(),
            client_key: self.key.clone(),
        }
    }

    pub(super) fn record_lifetime(&self) {
        record_credential_lifetime(&METRIC_LABEL, self.valid_from, self.valid_until);
    }
}
