//! A host the operator did not configure stays out of spans, logs, metrics and errors.

use std::{
    error::Error,
    net::{IpAddr, Ipv4Addr},
    process::Command,
    sync::Arc,
    time::Duration,
};

use baukit_egress::{
    ALLOWED_HOSTS_ENV, AddressPolicy, AllowedEndpoint, EGRESS_DESTINATION_INFO, EgressError,
    EgressOptions, EgressRequest, GuardedClient, GuardedConnector, GuardedGrpcChannel,
    HostAllowlist, StaticResolver,
};
use baukit_telemetry::testing::TraceCapture;
use metrics_exporter_prometheus::PrometheusBuilder;
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};
use rustls::{
    ServerConfig,
    pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer},
};
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::TcpListener,
};
use tokio_rustls::TlsAcceptor;
use url::Url;

const HOST: &str = "inbox.acme-tenant.test";
const TENANT: &str = "acme-tenant";
const USER_CHOSEN: &str = "user-chosen";
const LOOPBACK: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
const SHORT: Duration = Duration::from_millis(200);
/// Client libraries that write their own events at debug and trace level.
const HTTP_LIBRARIES: [&str; 5] = ["hyper", "reqwest", "h2", "rustls", "log"];

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

fn url(text: &str) -> Url {
    Url::parse(text).expect("test URL")
}

fn loopback() -> EgressOptions {
    EgressOptions::default().with_policy(AddressPolicy::AllowLoopback)
}

fn listing(hosts: &str) -> EgressOptions {
    loopback().with_host_allowlist(HostAllowlist::parse(hosts).expect("host allowlist"))
}

fn resolver(host: &str) -> Arc<StaticResolver> {
    Arc::new(StaticResolver::new().with_host(host, [LOOPBACK]))
}

fn client(options: EgressOptions) -> GuardedClient {
    GuardedClient::with_resolver("webhooks", resolver(HOST), options).expect("client")
}

/// Answers every connection with `reply`, or never when it is empty.
async fn server(reply: &'static str) -> u16 {
    let listener = TcpListener::bind((LOOPBACK, 0)).await.expect("bind");
    let port = listener.local_addr().expect("address").port();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut request = [0_u8; 4096];
                let _read = stream.read(&mut request).await;
                if reply.is_empty() {
                    std::future::pending::<()>().await;
                }
                let _written = stream.write_all(reply.as_bytes()).await;
            });
        }
    });
    port
}

async fn closed_port() -> u16 {
    let listener = TcpListener::bind((LOOPBACK, 0)).await.expect("bind");
    listener.local_addr().expect("address").port()
}

struct TlsServer {
    port: u16,
    root_pem: String,
}

/// A TLS server whose trusted certificate is for `certificate_host`.
async fn tls_server(certificate_host: &str) -> TestResult<TlsServer> {
    let mut root = CertificateParams::new(Vec::<String>::new())?;
    root.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let root = CertifiedIssuer::self_signed(root, KeyPair::generate()?)?;
    let key = KeyPair::generate()?;
    let leaf = CertificateParams::new(vec![certificate_host.to_owned()])?.signed_by(&key, &root)?;
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(
            vec![leaf.der().clone()],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der())),
        )?;
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind((LOOPBACK, 0)).await?;
    let port = listener.local_addr()?.port();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let _handshake = acceptor.accept(stream).await;
        }
    });
    Ok(TlsServer {
        port,
        root_pem: root.pem(),
    })
}

fn error_text(error: &EgressError) -> String {
    let mut text = format!("{error} {error:?}");
    let mut source = error.source();
    while let Some(cause) = source {
        text.push_str(&format!(" | {cause}"));
        source = cause.source();
    }
    text
}

fn from_http_library(target: &str) -> bool {
    HTTP_LIBRARIES
        .iter()
        .any(|library| target.starts_with(library))
}

/// Everything the crate wrote to spans, span events and logs.
fn telemetry(capture: &TraceCapture) -> String {
    let mut text = String::new();
    for span in capture.finished_spans() {
        text.push_str(&format!("{} {:?}\n", span.name, span.attributes));
        for event in span.events.iter() {
            let library = event.attributes.iter().any(|attribute| {
                attribute.key.as_str() == "target"
                    && from_http_library(attribute.value.as_str().as_ref())
            });
            if !library {
                text.push_str(&format!("{} {:?}\n", event.name, event.attributes));
            }
        }
    }
    for line in capture.log_lines() {
        let target = line.get("target").and_then(serde_json::Value::as_str);
        if !target.is_some_and(from_http_library) {
            text.push_str(&format!("{line}\n"));
        }
    }
    text
}

fn address_of(capture: &TraceCapture) -> String {
    attribute(capture, "server.address").expect("server.address")
}

fn attribute(capture: &TraceCapture, name: &str) -> Option<String> {
    let span = capture.span("egress.request").expect("the egress span");
    span.attributes
        .iter()
        .find(|attribute| attribute.key.as_str() == name)
        .map(|attribute| attribute.value.to_string())
}

fn assert_hidden(text: &str) {
    assert!(!text.contains(TENANT), "the user's host is in: {text}");
}

async fn assert_call_hides_host(options: EgressOptions, url: Url, code: Option<&str>) {
    let recorder = PrometheusBuilder::new().build_recorder();
    let scrape = recorder.handle();
    let _metrics = metrics::set_default_local_recorder(&recorder);
    let capture = TraceCapture::install();

    let result = client(options).execute(EgressRequest::get(url)).await;

    assert_eq!(result.as_ref().err().map(EgressError::code), code);
    assert_eq!(address_of(&capture), USER_CHOSEN);
    assert_eq!(attribute(&capture, "server.port"), None);
    assert_hidden(&telemetry(&capture));
    if let Err(error) = &result {
        assert_hidden(&error_text(error));
    }
    assert_hidden(&scrape.render());
}

#[test]
fn debug_output_hides_the_users_host() -> TestResult {
    let address = url(&format!("https://{HOST}/"));
    let endpoint = AllowedEndpoint::tenant_from_url(&address)?;
    let options = EgressOptions::default().with_policy(AddressPolicy::OnlyEndpoint(endpoint));
    assert_hidden(&format!("{options:?}"));
    assert_hidden(&format!("{:?}", EgressRequest::get(address.clone())));
    let channel = GuardedGrpcChannel::with_resolver("ingest", address, resolver(HOST), loopback())?;
    assert_hidden(&format!("{channel:?}"));
    Ok(())
}

#[tokio::test]
async fn an_answered_call_hides_the_users_host() {
    let port = server("HTTP/1.1 204 No Content\r\n\r\n").await;
    let url = url(&format!("http://{HOST}:{port}/hook"));
    assert_call_hides_host(loopback(), url, None).await;
}

#[tokio::test]
async fn a_failed_status_hides_the_users_host() {
    let port = server("HTTP/1.1 500 Oops\r\ncontent-length: 0\r\n\r\n").await;
    let url = url(&format!("http://{HOST}:{port}/hook"));
    assert_call_hides_host(loopback(), url, Some("upstream_status")).await;
}

#[tokio::test]
async fn a_redirect_hides_the_users_host() {
    let port = server(
        "HTTP/1.1 302 Found\r\nlocation: https://login.acme-tenant.test/\r\ncontent-length: 0\r\n\r\n",
    )
    .await;
    let url = url(&format!("http://{HOST}:{port}/hook"));
    let kept = loopback()
        .with_error_headers(["location"])
        .expect("header name");
    assert_call_hides_host(kept, url.clone(), Some("upstream_status")).await;
    assert_call_hides_host(loopback().with_redirect_responses(), url, None).await;
}

#[tokio::test]
async fn a_refused_connection_hides_the_users_host() {
    let url = url(&format!("http://{HOST}:{}/hook", closed_port().await));
    assert_call_hides_host(loopback(), url, Some("transport_failed")).await;
}

#[tokio::test]
async fn a_timeout_hides_the_users_host() {
    let url = url(&format!("http://{HOST}:{}/hook", server("").await));
    let options = loopback().with_request_timeout(SHORT).expect("timeout");
    assert_call_hides_host(options, url, Some("timeout")).await;
}

#[tokio::test]
async fn a_failed_lookup_hides_the_users_host() {
    let url = url("https://gone.acme-tenant.test/hook");
    assert_call_hides_host(loopback(), url, Some("resolve_failed")).await;
}

#[tokio::test]
async fn a_refused_url_hides_the_users_host() {
    let refused = [
        (
            EgressOptions::default(),
            format!("http://{HOST}/"),
            "destination_not_allowed",
        ),
        (
            EgressOptions::default(),
            format!("https://{HOST}/"),
            "blocked_address",
        ),
        (
            listing("api.provider.test"),
            format!("https://{HOST}/"),
            "destination_not_allowed",
        ),
    ];
    for (options, address, code) in refused {
        assert_call_hides_host(options, url(&address), Some(code)).await;
    }
}

#[tokio::test]
async fn a_certificate_for_another_name_hides_the_users_host() -> TestResult {
    let server = tls_server("other.acme-tenant.test").await?;
    let options = loopback().with_extra_root_certificates_pem(server.root_pem.as_bytes())?;
    let url = url(&format!("https://{HOST}:{}/hook", server.port));
    assert_call_hides_host(options, url, Some("transport_failed")).await;
    Ok(())
}

#[tokio::test]
async fn a_certificate_error_names_the_operators_host() -> TestResult {
    let server = tls_server("other.test").await?;
    let options = listing(HOST).with_extra_root_certificates_pem(server.root_pem.as_bytes())?;
    let url = url(&format!("https://{HOST}:{}/hook", server.port));

    let error = client(options)
        .execute(EgressRequest::get(url))
        .await
        .expect_err("the certificate is for another name");

    assert!(error_text(&error).contains(HOST), "{error:?}");
    Ok(())
}

#[tokio::test]
async fn an_error_about_an_address_a_user_typed_hides_it() {
    let url = url(&format!("http://127.0.0.1:{}/", closed_port().await));
    let capture = TraceCapture::install();

    let error = client(loopback())
        .execute(EgressRequest::get(url))
        .await
        .expect_err("nothing listens");

    assert!(!error_text(&error).contains("127.0.0.1"), "{error:?}");
    assert!(!telemetry(&capture).contains("127.0.0.1"));
}

#[tokio::test]
async fn a_tenants_endpoint_is_a_users_host() {
    let capture = TraceCapture::install();
    let endpoint =
        AllowedEndpoint::tenant_from_url(&url(&format!("https://{HOST}/"))).expect("endpoint");
    let options = EgressOptions::default()
        .with_policy(AddressPolicy::OnlyEndpoint(endpoint))
        .with_host_allowlist(HostAllowlist::parse(HOST).expect("host allowlist"));

    let error = client(options)
        .execute(EgressRequest::get(url(&format!("https://{HOST}/"))))
        .await
        .expect_err("a tenant's endpoint needs a public address");

    assert_eq!(error.code(), "blocked_address");
    assert_eq!(address_of(&capture), USER_CHOSEN);
}

#[tokio::test]
async fn a_tunnel_hides_the_users_host() {
    let capture = TraceCapture::install();
    let connector =
        GuardedConnector::with_resolver("proxy", resolver(HOST), loopback()).expect("connector");
    let open = url(&format!("http://{HOST}:{}/", server("").await));
    let closed = url(&format!("http://{HOST}:{}/", closed_port().await));

    connector.connect_tunnel(&open).await.expect("the tunnel");
    let error = connector
        .connect_tunnel(&closed)
        .await
        .expect_err("nothing listens");

    assert_hidden(&error_text(&error));
    assert_eq!(address_of(&capture), USER_CHOSEN);
    assert_hidden(&telemetry(&capture));
}

#[tokio::test]
async fn a_grpc_channel_hides_the_users_host() -> TestResult {
    let capture = TraceCapture::install();
    let server = tls_server("other.acme-tenant.test").await?;
    let options = loopback().with_extra_root_certificates_pem(server.root_pem.as_bytes())?;
    let address = url(&format!("https://{HOST}:{}/", server.port));
    let channel = GuardedGrpcChannel::with_resolver("ingest", address, resolver(HOST), options)?;

    let status = tower::ServiceExt::oneshot(
        channel,
        tonic::codegen::http::Request::new(tonic::body::Body::empty()),
    )
    .await
    .expect_err("the certificate is for another name");

    let error = status
        .source()
        .and_then(|source| source.downcast_ref::<EgressError>())
        .expect("the egress error");
    assert_hidden(&format!("{status} {status:?} {}", error_text(error)));
    assert_eq!(address_of(&capture), USER_CHOSEN);
    assert_hidden(&telemetry(&capture));
    Ok(())
}

#[tokio::test]
async fn the_deployment_wide_allowlist_names_no_host() {
    if std::env::var_os(ALLOWED_HOSTS_ENV).is_none() {
        let output = Command::new(std::env::current_exe().expect("test binary"))
            .args([
                "--exact",
                "host_origin::the_deployment_wide_allowlist_names_no_host",
            ])
            .env(ALLOWED_HOSTS_ENV, HOST)
            .output()
            .expect("child test process");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        return;
    }
    let port = server("HTTP/1.1 204 No Content\r\n\r\n").await;
    let url = url(&format!("http://{HOST}:{port}/hook"));
    assert_call_hides_host(loopback(), url, None).await;
}

fn destination_info(build: impl FnOnce()) -> Vec<String> {
    let recorder = PrometheusBuilder::new().build_recorder();
    metrics::with_local_recorder(&recorder, build);
    let mut series: Vec<String> = recorder
        .handle()
        .render()
        .lines()
        .filter_map(|line| line.strip_prefix(EGRESS_DESTINATION_INFO))
        .map(str::to_owned)
        .collect();
    series.sort();
    series
}

fn info(server_address: &str) -> String {
    format!(r#"{{destination="provider",server_address="{server_address}"}} 1"#)
}

fn info_of_client(options: EgressOptions) -> Vec<String> {
    destination_info(|| {
        GuardedClient::new("provider", options).expect("client");
    })
}

#[test]
fn the_gauge_lists_the_operators_hosts() {
    let endpoint = |build: fn(&str, u16, bool) -> Result<_, _>| {
        let endpoint = build("api.provider.test", 443, false).expect("endpoint");
        EgressOptions::default().with_policy(AddressPolicy::OnlyEndpoint(endpoint))
    };
    assert_eq!(
        info_of_client(endpoint(AllowedEndpoint::new)),
        [info("api.provider.test")]
    );
    assert_eq!(
        info_of_client(endpoint(AllowedEndpoint::tenant)),
        [info(USER_CHOSEN)]
    );
    assert_eq!(info_of_client(loopback()), [info(USER_CHOSEN)]);
    assert_eq!(
        info_of_client(listing("b.test *.shops.test a.test b.test")),
        [info("*.shops.test"), info("a.test"), info("b.test")]
    );
}

#[test]
fn connectors_and_grpc_channels_are_in_the_gauge() {
    let connector = destination_info(|| {
        GuardedConnector::new("provider", listing("a.test")).expect("connector");
    });
    let channel = destination_info(|| {
        GuardedGrpcChannel::new("provider", url("https://a.test"), loopback()).expect("channel");
    });
    assert_eq!(connector, [info("a.test")]);
    assert_eq!(channel, [info(USER_CHOSEN)]);
}

#[test]
fn the_gauge_counts_hosts_past_the_twentieth_as_other() {
    let hosts: Vec<String> = (10..32).map(|index| format!("h{index}.test")).collect();
    let mut expected: Vec<String> = hosts.iter().take(20).map(|host| info(host)).collect();
    expected.push(info("other"));

    assert_eq!(info_of_client(listing(&hosts.join(","))), expected);
}

async fn address_in_span(options: EgressOptions, host: &str, port: u16) -> String {
    let capture = TraceCapture::install();
    let client = GuardedClient::with_resolver("provider", resolver(host), options).expect("client");
    client
        .execute(EgressRequest::get(url(&format!("http://{host}:{port}/"))))
        .await
        .expect("the server answers");
    assert_eq!(
        attribute(&capture, "server.port"),
        Some(port.to_string()),
        "the operator's port is recorded"
    );
    address_of(&capture)
}

#[tokio::test]
async fn an_operators_host_is_in_the_span() {
    let port = server("HTTP/1.1 204 No Content\r\nconnection: close\r\n\r\n").await;
    let endpoint = AllowedEndpoint::new("127.0.0.1", port, true).expect("endpoint");
    let only = EgressOptions::default().with_policy(AddressPolicy::OnlyEndpoint(endpoint));

    assert_eq!(address_in_span(only, "127.0.0.1", port).await, "127.0.0.1");
    assert_eq!(
        address_in_span(listing("API.provider.test."), "api.provider.test", port).await,
        "api.provider.test"
    );
}

#[tokio::test]
async fn a_host_under_a_wildcard_is_in_the_span_as_the_pattern() {
    let port = server("HTTP/1.1 204 No Content\r\nconnection: close\r\n\r\n").await;
    let options = listing("api.provider.test *.shops.test");
    assert_eq!(
        address_in_span(options, "acme.shops.test", port).await,
        "*.shops.test"
    );
}
