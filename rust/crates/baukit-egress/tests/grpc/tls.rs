use std::sync::Arc;

use baukit_egress::{EgressOptions, GuardedGrpcChannel, StaticResolver};
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};
use rustls::{
    RootCertStore, ServerConfig,
    pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer},
    server::WebPkiClientVerifier,
};
use tonic::Code;

use crate::support::{Channel, ECHO, HOST, LOOPBACK, Server, channel, loopback, unary};

const OTHER_HOST: &str = "other.test";

type Issuer = CertifiedIssuer<'static, KeyPair>;

fn authority() -> Issuer {
    let mut params = CertificateParams::new(Vec::<String>::new()).expect("params");
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    CertifiedIssuer::self_signed(params, KeyPair::generate().expect("key")).expect("authority")
}

fn leaf(name: &str, issuer: &Issuer) -> (rcgen::Certificate, KeyPair) {
    let key = KeyPair::generate().expect("key");
    let certificate = CertificateParams::new(vec![name.to_owned()])
        .expect("params")
        .signed_by(&key, issuer)
        .expect("leaf");
    (certificate, key)
}

fn server_config(authority: &Issuer, clients: Option<&Issuer>) -> ServerConfig {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let builder = ServerConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()
        .expect("protocol versions");
    let builder = match clients {
        None => builder.with_no_client_auth(),
        Some(clients) => {
            let mut roots = RootCertStore::empty();
            roots.add(clients.der().clone()).expect("client root");
            builder.with_client_cert_verifier(
                WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider)
                    .build()
                    .expect("client verifier"),
            )
        }
    };
    let (certificate, key) = leaf(HOST, authority);
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der()));
    let mut config = builder
        .with_single_cert(vec![certificate.der().clone()], key)
        .expect("server certificate");
    config.alpn_protocols = vec![b"h2".to_vec()];
    config
}

fn trusting(authority: &Issuer) -> EgressOptions {
    loopback()
        .with_extra_root_certificates_pem(authority.pem().as_bytes())
        .expect("root")
}

#[tokio::test]
async fn tls_needs_the_private_root_and_the_right_host_name() {
    let authority = authority();
    let server = Server::tls(server_config(&authority, None)).await;

    let answer = unary(
        &channel(server.tls_url(HOST), trusting(&authority)),
        ECHO,
        "x",
    )
    .await;
    assert_eq!(answer.expect("trusted"), b"x");

    let error = unary(&channel(server.tls_url(HOST), loopback()), ECHO, "x")
        .await
        .expect_err("the root is unknown");
    assert_eq!(error.code(), Code::Unavailable);

    let resolver = Arc::new(StaticResolver::new().with_host(OTHER_HOST, [LOOPBACK]));
    let wrong_name = GuardedGrpcChannel::with_resolver(
        "ingest",
        server.tls_url(OTHER_HOST),
        resolver,
        trusting(&authority),
    )
    .expect("channel");
    let error = unary(&wrong_name, ECHO, "x")
        .await
        .expect_err("the certificate names another host");
    assert_eq!(error.code(), Code::Unavailable);
    assert_eq!(server.connections(), 3);
    assert_eq!(server.calls().len(), 1);
}

#[tokio::test]
async fn a_client_identity_is_presented_and_stays_secret() {
    let authority = authority();
    let clients = self::authority();
    let server = Server::tls(server_config(&authority, Some(&clients))).await;
    let anonymous: Channel = channel(server.tls_url(HOST), trusting(&authority));
    unary(&anonymous, ECHO, "x")
        .await
        .expect_err("the server wants a certificate");
    assert_eq!(server.calls().len(), 0);

    let (certificate, key) = leaf("agent", &clients);
    let key_pem = key.serialize_pem();
    let identified = anonymous
        .clone()
        .with_client_identity_pem(certificate.pem().as_bytes(), key_pem.as_bytes())
        .expect("identity");
    unary(&identified, ECHO, "x").await.expect("identified");
    unary(&identified.streaming(), ECHO, "x")
        .await
        .expect("streams are identified too");

    let (_, other_key) = leaf("agent", &clients);
    let other_key = other_key.serialize_pem();
    let broken_key = key_pem.replace("END PRIVATE KEY", "END");
    let mismatched = anonymous
        .clone()
        .with_client_identity_pem(certificate.pem().as_bytes(), other_key.as_bytes())
        .expect_err("the key belongs to another certificate");
    let malformed = anonymous
        .with_client_identity_pem(certificate.pem().as_bytes(), broken_key.as_bytes())
        .expect_err("malformed key");
    let shown = format!("{identified:?} {mismatched:?} {mismatched} {malformed:?} {malformed}");
    for pem in [&key_pem, &other_key] {
        for line in pem.lines().filter(|line| !line.starts_with("-----")) {
            assert!(!shown.contains(line), "{shown}");
        }
    }
}
