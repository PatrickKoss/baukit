use rcgen::{CertificateParams, DnType, KeyPair};

use super::*;

fn fixed(value: impl Into<String>) -> LiveSecret {
    LiveSecret::fixed(Secret::new(value.into()))
}

fn certificate_settings(username: &str) -> RedisConnectionSettings {
    let key = KeyPair::generate().expect("key");
    let mut params = CertificateParams::default();
    params.distinguished_name.push(DnType::CommonName, "app");
    let cert = params.self_signed(&key).expect("certificate");
    RedisConnectionSettings::new("rediss://localhost/").with_credentials(
        RedisCredentials::ClientCertificate {
            username: fixed(username),
            cert: fixed(cert.pem()),
            key: fixed(key.serialize_pem()),
        },
    )
}

#[test]
fn debug_hides_the_url_and_the_credentials() {
    let settings = RedisConnectionSettings::new("rediss://user:s3cret@redis.internal/")
        .with_credentials(RedisCredentials::Password {
            username: fixed("app"),
            password: fixed("s3cret"),
        });
    assert!(!format!("{settings:?}").contains("s3cret"));
}

#[tokio::test]
async fn ca_file_without_a_certificate_is_refused() {
    let file = tempfile::NamedTempFile::new().expect("temporary file");
    let settings = RedisConnectionSettings::new("rediss://localhost/").with_ca_file(file.path());

    let error = settings
        .view()
        .await
        .err()
        .expect("an empty CA file trusts nobody");

    assert!(error.to_string().contains("no PEM certificate"), "{error}");
}

#[tokio::test]
async fn a_client_certificate_must_name_the_acl_user() {
    let view = certificate_settings("app").view().await.expect("settings");
    assert!(view.needs_tls());
    assert!(view.tls_certificates().client_tls.is_some());

    let error = certificate_settings("other")
        .view()
        .await
        .err()
        .expect("the certificate names another user");
    assert!(error.to_string().contains("common name"), "{error}");
}

#[tokio::test]
async fn tls_certificates_leave_a_process_crypto_provider() {
    RedisConnectionSettings::new("rediss://localhost/")
        .view()
        .await
        .expect("settings")
        .tls_certificates();

    assert!(CryptoProvider::get_default().is_some());
}
