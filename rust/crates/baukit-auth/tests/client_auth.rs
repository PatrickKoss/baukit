//! `OAuthClient` against a server that records the bytes of every request.
#![cfg(test)]

use std::{
    fs,
    future::{Future as _, poll_fn},
    io::{self, Write},
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    pin::pin,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    task::Poll,
    time::Duration,
};

use axum::{Router, http::StatusCode, routing::post};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use baukit_auth::client_auth::{
    ClientAuth, ClientAuthError, OAuthClient, OAuthClientError, OAuthErrorCode,
};
use baukit_config::{
    BaukitConfig, ConfigLoader, Environment, LiveSecret, PollOutcome, Secret, SecretReloader,
    Validate, ValidationErrors,
};
use baukit_core::clock::{Clock, Timestamp};
use baukit_egress::{AddressPolicy, EgressError, EgressOptions, GuardedClient};
use baukit_test::RefusingPort;
use serde::{Deserialize, Serialize};
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::{TcpListener, TcpStream},
    sync::Barrier,
};
use tracing_subscriber::fmt::MakeWriter;
use url::Url;

const CLIENT_ID: &str = "app one:1";
const SECRET: &str = "p@ss w%+\u{fc}";
const ENCODED_SECRET: &str = "p%40ss+w%25%2B%C3%BC";
/// Payload: `{"sub":"system:serviceaccount:shop:api","exp":1900000000}`.
const ASSERTION: &str = "eyJhbGciOiJSUzI1NiJ9.eyJzdWIiOiJzeXN0ZW06c2VydmljZWFjY291bnQ6c2hvcDphcGkiLCJleHAiOjE5MDAwMDAwMDB9.c2lnbmF0dXJl";
const ASSERTION_EXPIRY: i64 = 1_900_000_000;
const GRANT: &[(&str, &str)] = &[("grant_type", "client_credentials"), ("scope", "a b")];
const INVALID_CLIENT: &str = r#"{"error":"invalid_client"}"#;
/// The answer of Keycloak's token endpoint to a wrong client secret, with status 401.
const UNAUTHORIZED_CLIENT: &str = r#"{"error":"unauthorized_client","error_description":"Invalid client or Invalid client credentials"}"#;
const REFUSALS: [(u16, &str); 3] = [
    (400, INVALID_CLIENT),
    (401, INVALID_CLIENT),
    (401, UNAUTHORIZED_CLIENT),
];

const METHOD_FILE: &str = "OAUTH_APP__IDP__METHOD";
const SECRET_FILE: &str = "OAUTH_APP__IDP__CLIENT_SECRET";

type Answer = (u16, String);

/// Answers each request with `answer` and keeps the request as it arrived.
struct Server {
    endpoint: Url,
    requests: Arc<Mutex<Vec<String>>>,
}

impl Server {
    async fn start(answer: impl Fn(&str) -> Answer + Send + Sync + 'static) -> Self {
        Self::start_with_barrier(1, answer).await
    }

    /// Holds the first `together` requests until all of them have arrived.
    async fn start_with_barrier(
        together: usize,
        answer: impl Fn(&str) -> Answer + Send + Sync + 'static,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let port = listener.local_addr().expect("address").port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&requests);
        let answer = Arc::new(answer);
        let barrier = Arc::new(Barrier::new(together));
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let (seen, answer, barrier) =
                    (Arc::clone(&seen), Arc::clone(&answer), Arc::clone(&barrier));
                tokio::spawn(async move {
                    let request = read_request(&mut stream).await;
                    let position = {
                        let mut seen = seen.lock().expect("requests");
                        seen.push(request.clone());
                        seen.len()
                    };
                    if position <= together {
                        barrier.wait().await;
                    }
                    let (status, body) = answer(&request);
                    let response = format!(
                        "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{body}",
                        body.len()
                    );
                    stream.write_all(response.as_bytes()).await.expect("answer");
                });
            }
        });
        Self {
            endpoint: Url::parse(&format!("http://127.0.0.1:{port}/token")).expect("url"),
            requests,
        }
    }

    fn requests(&self) -> Vec<String> {
        self.requests.lock().expect("requests").clone()
    }
}

async fn read_request(stream: &mut TcpStream) -> String {
    let mut bytes = Vec::new();
    loop {
        let read = stream.read_buf(&mut bytes).await.expect("read");
        let text = String::from_utf8_lossy(&bytes);
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let length: usize = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length: "))
                .expect("a content length")
                .parse()
                .expect("a number");
            if body.len() >= length {
                return text.into_owned();
            }
        }
        assert!(read > 0, "the request ended early: {text}");
    }
}

fn egress() -> GuardedClient {
    let options = EgressOptions::default()
        .with_policy(AddressPolicy::AllowLoopback)
        .with_error_body_limit(4096)
        .expect("limit");
    GuardedClient::new("idp", options).expect("client")
}

fn client(auth: ClientAuth) -> OAuthClient {
    OAuthClient::new(egress(), CLIENT_ID, auth).expect("OAuth client")
}

fn fixed(value: &str) -> LiveSecret {
    LiveSecret::fixed(Secret::new(value.to_owned()))
}

fn accept(_: &str) -> Answer {
    (200, r#"{"access_token":"t"}"#.to_owned())
}

fn refuse(_: &str) -> Answer {
    (401, INVALID_CLIENT.to_owned())
}

#[derive(Debug, Default, Deserialize, Serialize)]
struct Product {
    #[serde(skip_serializing)]
    idp: Option<ClientAuth>,
}

impl Validate for Product {
    fn validate(&self) -> Result<(), ValidationErrors> {
        Ok(())
    }
}

/// A product whose client secret lives in a file.
struct Deployment {
    directory: TempDir,
    reloader: SecretReloader,
    client: OAuthClient,
}

impl Deployment {
    fn start(secret: &str) -> Self {
        Self::start_with(secret, client)
    }

    fn start_with(secret: &str, client: impl FnOnce(ClientAuth) -> OAuthClient) -> Self {
        let directory = TempDir::new().expect("directory");
        write_secret(directory.path(), secret);
        fs::write(directory.path().join(METHOD_FILE), "client_secret_post").expect("method");
        let (config, reloader): (BaukitConfig<Product>, _) =
            ConfigLoader::new("oauth-app", Environment::Production)
                .expect("loader")
                .secrets_dir(directory.path())
                .load_reloadable()
                .expect("configuration");
        Self {
            client: client(config.product.idp.expect("client authentication")),
            directory,
            reloader,
        }
    }

    fn rotate(&self, secret: &str) {
        write_secret(self.directory.path(), secret);
    }
}

fn write_secret(directory: &Path, secret: &str) {
    let next = directory.join("next");
    fs::write(&next, secret).expect("secret");
    fs::rename(next, directory.join(SECRET_FILE)).expect("replace");
}

fn assertion_file(content: &str) -> (TempDir, ClientAuth) {
    let directory = TempDir::new().expect("directory");
    let path = directory.path().join("token");
    fs::write(&path, content).expect("assertion");
    (directory, ClientAuth::ClientAssertionFile { path })
}

fn jwt(claims: &str) -> String {
    format!("e30.{}.c2ln", URL_SAFE_NO_PAD.encode(claims))
}

#[tokio::test]
async fn each_method_sends_exactly_these_bytes() {
    let (_directory, assertion) = assertion_file(&format!("{ASSERTION}\n"));
    let cases = [
        (
            ClientAuth::None,
            "",
            "grant_type=client_credentials&scope=a+b&client_id=app+one%3A1".to_owned(),
        ),
        (
            ClientAuth::ClientSecretBasic {
                client_secret: fixed(SECRET),
            },
            "authorization: Basic YXBwK29uZSUzQTE6cCU0MHNzK3clMjUlMkIlQzMlQkM=\r\n",
            "grant_type=client_credentials&scope=a+b".to_owned(),
        ),
        (
            ClientAuth::ClientSecretPost {
                client_secret: fixed(SECRET),
            },
            "",
            format!(
                "grant_type=client_credentials&scope=a+b&client_id=app+one%3A1&client_secret={ENCODED_SECRET}"
            ),
        ),
        (
            assertion,
            "",
            format!(
                "grant_type=client_credentials&scope=a+b&client_id=app+one%3A1\
                 &client_assertion_type=urn%3Aietf%3Aparams%3Aoauth%3Aclient-assertion-type%3Ajwt-bearer\
                 &client_assertion={ASSERTION}"
            ),
        ),
    ];
    let server = Server::start(accept).await;
    let port = server.endpoint.port().expect("port");
    for (index, (auth, authorization, body)) in cases.into_iter().enumerate() {
        let method = auth.method();
        let response = client(auth)
            .post_form(&server.endpoint, GRANT)
            .await
            .expect("accepted");
        assert_eq!(response.body(), br#"{"access_token":"t"}"#);
        let expected = format!(
            "POST /token HTTP/1.1\r\n\
             accept: application/json\r\n\
             content-type: application/x-www-form-urlencoded\r\n\
             {authorization}\
             host: 127.0.0.1:{port}\r\n\
             content-length: {}\r\n\r\n{body}",
            body.len()
        );
        assert_eq!(server.requests()[index], expected, "{method}");
    }
}

#[test]
fn settings_select_the_method_and_reject_what_it_does_not_use() {
    let parse = |settings| serde_json::from_str::<ClientAuth>(settings);
    for (settings, method) in [
        (r#"{"method":"none"}"#, "none"),
        (
            r#"{"method":"client_secret_basic","client_secret":"s"}"#,
            "client_secret_basic",
        ),
        (
            r#"{"method":"client_secret_post","client_secret":"s"}"#,
            "client_secret_post",
        ),
        (
            r#"{"method":"client_assertion_file","path":"/token"}"#,
            "client_assertion_file",
        ),
    ] {
        assert_eq!(parse(settings).expect(settings).method(), method);
    }
    for settings in [
        r"{}",
        r#"{"method":"client_secret_jwt","client_secret":"hidden"}"#,
        r#"{"method":"none","client_secret":"hidden"}"#,
        r#"{"method":"client_secret_basic"}"#,
        r#"{"method":"client_secret_basic","client_secret":" "}"#,
        r#"{"method":"client_assertion_file","path":"/token","client_secret":"hidden"}"#,
    ] {
        let error = parse(settings).expect_err(settings).to_string();
        assert!(!error.contains("hidden"), "{error}");
    }
}

#[test]
fn an_unusable_client_is_refused_at_construction() {
    assert!(matches!(
        OAuthClient::new(egress(), "", ClientAuth::None),
        Err(ClientAuthError::EmptyClientId)
    ));
    let without_error_bodies = GuardedClient::new("idp", EgressOptions::default()).expect("client");
    assert!(matches!(
        OAuthClient::new(without_error_bodies, CLIENT_ID, ClientAuth::None),
        Err(ClientAuthError::ErrorBodiesDisabled)
    ));
}

#[test]
fn the_method_must_be_in_the_discovery_document() {
    let basic = ClientAuth::ClientSecretBasic {
        client_secret: fixed(SECRET),
    };
    let post = ClientAuth::ClientSecretPost {
        client_secret: fixed(SECRET),
    };
    let assertion = ClientAuth::ClientAssertionFile {
        path: PathBuf::from("/token"),
    };
    let list = |methods: &[&str]| -> Vec<String> {
        methods.iter().map(|method| (*method).to_owned()).collect()
    };
    let all = list(&[
        "client_secret_basic",
        "client_secret_post",
        "private_key_jwt",
    ]);
    for auth in [&basic, &post, &assertion] {
        let name = auth.method();
        assert!(auth.check_supported(Some(&all)).is_ok(), "{name}");
        assert!(auth.check_supported(Some(&[])).is_err(), "{name}");
        assert_eq!(
            auth.check_supported(None).is_ok(),
            name == "client_secret_basic",
            "{name}"
        );
    }
    for supported in [None, Some([].as_slice()), Some(all.as_slice())] {
        assert!(ClientAuth::None.check_supported(supported).is_ok());
    }
    let own_name_only = list(&["client_assertion_file"]);
    let error = assertion
        .check_supported(Some(&own_name_only))
        .expect_err("not a registered method");
    assert!(error.to_string().contains("private_key_jwt"), "{error}");
}

#[test]
fn only_a_client_with_a_credential_is_confidential() {
    let (_directory, assertion) = assertion_file(ASSERTION);
    for auth in [
        ClientAuth::ClientSecretBasic {
            client_secret: fixed(SECRET),
        },
        ClientAuth::ClientSecretPost {
            client_secret: fixed(SECRET),
        },
        assertion,
    ] {
        assert!(auth.check_confidential().is_ok(), "{}", auth.method());
    }
    assert!(matches!(
        ClientAuth::None.check_confidential(),
        Err(ClientAuthError::PublicClient)
    ));
    let empty = ClientAuth::ClientSecretPost {
        client_secret: fixed(""),
    };
    assert!(matches!(
        empty.check_confidential(),
        Err(ClientAuthError::EmptySecret)
    ));
}

#[tokio::test]
async fn both_attempts_share_one_request_timeout() {
    const TIMEOUT: Duration = Duration::from_secs(2);
    const ANSWER_DELAY: Duration = Duration::from_millis(1200);
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&calls);
    let refuse_slowly = post(move || async move {
        seen.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(ANSWER_DELAY).await;
        (StatusCode::UNAUTHORIZED, INVALID_CLIENT)
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = listener.local_addr().expect("address");
    let endpoint = Url::parse(&format!("http://{address}/token")).expect("url");
    let app = Router::new().route("/token", refuse_slowly);
    tokio::spawn(async move { axum::serve(listener, app).await });
    let deployment = Deployment::start_with("old", |auth| {
        let options = EgressOptions::default()
            .with_policy(AddressPolicy::AllowLoopback)
            .with_request_timeout(TIMEOUT)
            .and_then(|options| options.with_error_body_limit(4096))
            .expect("options");
        let egress = GuardedClient::new("idp", options).expect("client");
        OAuthClient::new(egress, CLIENT_ID, auth).expect("OAuth client")
    });
    deployment.rotate("new");
    let error = deployment
        .client
        .post_form(&endpoint, GRANT)
        .await
        .expect_err("the second attempt runs out of time");
    assert!(
        matches!(error, OAuthClientError::Request(EgressError::Timeout)),
        "{error:?}"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_rotated_secret_is_reread_and_sent_once_more() {
    for (status, body) in REFUSALS {
        let server = Server::start(move |request| {
            if request.ends_with("client_secret=new") {
                accept(request)
            } else {
                (status, body.to_owned())
            }
        })
        .await;
        let deployment = Deployment::start("old");
        deployment.rotate("new");
        deployment
            .client
            .post_form(&server.endpoint, GRANT)
            .await
            .expect("the new secret is accepted");
        let requests = server.requests();
        assert_eq!(requests.len(), 2);
        assert!(requests[0].ends_with("client_secret=old"));
        assert!(requests[1].ends_with("client_secret=new"));
        assert!(matches!(
            deployment.reloader.poll(),
            PollOutcome::Changed(files) if files == [SECRET_FILE]
        ));
    }
}

#[tokio::test]
async fn an_unchanged_secret_is_not_sent_again() {
    for (status, body) in REFUSALS {
        let server = Server::start(move |_| (status, body.to_owned())).await;
        let deployment = Deployment::start("wrong");
        let error = deployment
            .client
            .post_form(&server.endpoint, GRANT)
            .await
            .expect_err("refused");
        assert!(
            matches!(error, OAuthClientError::ClientRefused { status: refused } if refused == status),
            "{status} {body}: {error:?}"
        );
        assert_eq!(server.requests().len(), 1, "{status} {body}");
    }
}

#[tokio::test]
async fn a_second_refusal_ends_the_call() {
    let server = Server::start(refuse).await;
    let deployment = Deployment::start("old");
    deployment.rotate("also wrong");
    let error = deployment
        .client
        .post_form(&server.endpoint, GRANT)
        .await
        .expect_err("refused twice");
    assert!(matches!(error, OAuthClientError::ClientRefused { .. }));
    assert_eq!(server.requests().len(), 2);
}

#[tokio::test]
async fn callers_refused_at_once_all_recover_with_one_retry_each() {
    const CALLERS: usize = 20;
    let server = Server::start_with_barrier(CALLERS, |request| {
        if request.ends_with("client_secret=new") {
            accept(request)
        } else {
            refuse(request)
        }
    })
    .await;
    let deployment = Deployment::start("old");
    deployment.rotate("new");
    let calls: Vec<_> = (0..CALLERS)
        .map(|_| {
            let client = deployment.client.clone();
            let endpoint = server.endpoint.clone();
            tokio::spawn(async move { client.post_form(&endpoint, GRANT).await })
        })
        .collect();
    for call in calls {
        call.await.expect("join").expect("recovered");
    }
    let with = |secret: &str| {
        let suffix = format!("client_secret={secret}");
        server
            .requests()
            .iter()
            .filter(|request| request.ends_with(&suffix))
            .count()
    };
    assert_eq!((with("old"), with("new")), (CALLERS, CALLERS));
}

#[tokio::test]
async fn other_failures_keep_their_kind_and_are_not_retried() {
    type Check = fn(&OAuthClientError) -> bool;
    let cases: [(u16, &str, Check); 7] = [
        (400, r#"{"error":"invalid_grant"}"#, |error| {
            matches!(
                error,
                OAuthClientError::Rejected {
                    status: StatusCode::BAD_REQUEST,
                    error: OAuthErrorCode::InvalidGrant
                }
            )
        }),
        (400, UNAUTHORIZED_CLIENT, |error| {
            matches!(
                error,
                OAuthClientError::Rejected {
                    status: StatusCode::BAD_REQUEST,
                    error: OAuthErrorCode::UnauthorizedClient
                }
            )
        }),
        (400, r#"{"error":"made_up"}"#, |error| {
            matches!(
                error,
                OAuthClientError::Rejected {
                    error: OAuthErrorCode::Other,
                    ..
                }
            )
        }),
        (401, "<html>", is_status),
        (429, INVALID_CLIENT, is_status),
        (503, INVALID_CLIENT, is_status),
        (404, "", is_status),
    ];
    for (status, body, expected) in cases {
        let server = Server::start(move |_| (status, body.to_owned())).await;
        let deployment = Deployment::start("old");
        deployment.rotate("new");
        let error = deployment
            .client
            .post_form(&server.endpoint, GRANT)
            .await
            .expect_err("failed");
        assert!(expected(&error), "{status} {body}: {error:?}");
        assert_eq!(server.requests().len(), 1, "{status} {body}");
    }

    let closed = RefusingPort::new().expect("a free port");
    let endpoint = format!("http://{}/token", closed.address());
    let error = client(ClientAuth::None)
        .post_form(&Url::parse(&endpoint).expect("url"), GRANT)
        .await
        .expect_err("no server");
    assert!(
        matches!(error, OAuthClientError::Request(EgressError::Transport(_))),
        "{error:?}"
    );
}

fn is_status(error: &OAuthClientError) -> bool {
    matches!(error, OAuthClientError::Request(EgressError::Status { .. }))
}

#[derive(Clone)]
struct SteppedClock(Arc<Mutex<Timestamp>>);

impl Clock for SteppedClock {
    fn now(&self) -> Timestamp {
        *self.0.lock().expect("time")
    }

    fn instant(&self) -> std::time::Instant {
        baukit_core::clock::SystemClock.instant()
    }
}

#[tokio::test]
async fn an_expired_assertion_is_not_sent_and_a_corrected_clock_recovers() {
    let server = Server::start(accept).await;
    let at = |second| Timestamp::from_second(second).expect("timestamp");
    let time = Arc::new(Mutex::new(at(ASSERTION_EXPIRY)));
    let (_directory, auth) = assertion_file(ASSERTION);
    let client =
        OAuthClient::with_clock(egress(), CLIENT_ID, auth, SteppedClock(Arc::clone(&time)))
            .expect("client");

    let error = client
        .post_form(&server.endpoint, GRANT)
        .await
        .expect_err("expired");
    assert!(matches!(
        error,
        OAuthClientError::Credential(ClientAuthError::AssertionExpired { expired_at, .. })
            if expired_at == at(ASSERTION_EXPIRY)
    ));
    assert_eq!(server.requests().len(), 0);

    *time.lock().expect("time") = at(ASSERTION_EXPIRY - 1);
    client
        .post_form(&server.endpoint, GRANT)
        .await
        .expect("valid for one more second");
}

#[tokio::test]
async fn a_renewed_assertion_is_sent_and_a_refused_one_is_not_repeated() {
    let server = Server::start(refuse).await;
    let (directory, auth) = assertion_file(ASSERTION);
    let client = client(auth);
    let renewed = jwt(r#"{"exp":1900000600.5}"#);
    for expected in [ASSERTION, renewed.as_str()] {
        fs::write(directory.path().join("token"), expected).expect("assertion");
        let error = client
            .post_form(&server.endpoint, GRANT)
            .await
            .expect_err("refused");
        assert!(matches!(error, OAuthClientError::ClientRefused { .. }));
        let last = server.requests().pop().expect("a request");
        assert!(last.ends_with(&format!("client_assertion={expected}")));
    }
    assert_eq!(server.requests().len(), 2);
}

#[tokio::test]
async fn a_file_without_a_usable_jwt_is_a_configuration_fault() {
    let server = Server::start(accept).await;
    for content in [
        String::new(),
        "not a jwt".to_owned(),
        "e30.e30".to_owned(),
        format!("{ASSERTION}.more"),
        jwt(r#"{"sub":"a"}"#),
        jwt(r#"{"exp":"soon"}"#),
        jwt(r#"{"exp":1e300}"#),
        "e30.***.c2ln".to_owned(),
    ] {
        let (_directory, auth) = assertion_file(&content);
        assert!(
            matches!(
                client(auth).post_form(&server.endpoint, GRANT).await,
                Err(OAuthClientError::Credential(
                    ClientAuthError::MalformedAssertion { .. }
                ))
            ),
            "{content}"
        );
    }
    let missing = ClientAuth::ClientAssertionFile {
        path: PathBuf::from("/nonexistent/token"),
    };
    assert!(matches!(
        client(missing).post_form(&server.endpoint, GRANT).await,
        Err(OAuthClientError::Credential(
            ClientAuthError::AssertionFile {
                kind: io::ErrorKind::NotFound,
                ..
            }
        ))
    ));
    assert_eq!(server.requests().len(), 0);
}

/// A directory that the kubelet fills as a projected volume:
/// <https://github.com/kubernetes/kubernetes/blob/v1.34.0/pkg/volume/util/atomic_writer.go>.
struct ProjectedVolume {
    root: TempDir,
    tokens: [String; 2],
}

impl ProjectedVolume {
    /// Publishes version 0. Even and odd versions have different tokens.
    fn start() -> Self {
        let tokens = [0, 8000].map(|padding| {
            let padding = "x".repeat(padding);
            jwt(&format!(r#"{{"pad":"{padding}","exp":1900000000}}"#))
        });
        let root = TempDir::new().expect("volume");
        let volume = Self { root, tokens };
        volume.write(0);
        volume.link(0);
        symlink("..data/token", volume.token()).expect("link");
        volume
    }

    fn token(&self) -> PathBuf {
        self.root.path().join("token")
    }

    fn version(&self, number: usize) -> PathBuf {
        self.root.path().join(format!("..version_{number}"))
    }

    fn write(&self, number: usize) {
        fs::create_dir(self.version(number)).expect("version");
        fs::write(self.version(number).join("token"), &self.tokens[number % 2]).expect("token");
    }

    fn link(&self, number: usize) {
        let new_link = self.root.path().join("..data_tmp");
        symlink(self.version(number), &new_link).expect("link");
        fs::rename(&new_link, self.root.path().join("..data")).expect("swap");
    }

    fn remove(&self, number: usize) {
        fs::remove_dir_all(self.version(number)).expect("remove");
    }
}

#[test]
fn a_token_that_a_swap_removed_during_the_read_is_read_again() {
    let one_file_task_at_a_time = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .expect("runtime");
    one_file_task_at_a_time.block_on(async {
        let server = Server::start(accept).await;
        let volume = ProjectedVolume::start();
        let client = client(ClientAuth::ClientAssertionFile {
            path: volume.token(),
        });
        volume.write(1);
        volume.remove(0);

        let (release, released) = mpsc::channel();
        let hold_file_tasks = tokio::task::spawn_blocking(move || released.recv());

        let mut call = pin!(client.post_form(&server.endpoint, GRANT));
        assert!(
            poll_fn(|context| Poll::Ready(call.as_mut().poll(context)))
                .await
                .is_pending()
        );
        let swap_after_first_read = tokio::task::spawn_blocking(move || {
            volume.link(1);
            volume
        });
        release.send(()).expect("the file tasks wait");
        hold_file_tasks
            .await
            .expect("the held task ends")
            .expect("the release arrives");
        let volume = swap_after_first_read.await.expect("the swap");
        call.await.expect("the second read");

        let request = server.requests().pop().expect("a request");
        assert!(request.ends_with(&format!("client_assertion={}", volume.tokens[1])));
    });
}

/// The kubelet swaps a volume at most once per sync, so each request meets one swap.
#[tokio::test]
async fn a_swap_of_the_projected_volume_never_sends_half_a_token() {
    const REQUESTS: usize = 300;
    let server = Server::start(accept).await;
    let volume = Arc::new(ProjectedVolume::start());
    let client = client(ClientAuth::ClientAssertionFile {
        path: volume.token(),
    });
    for number in 1..=REQUESTS {
        volume.write(number);
        let kubelet = tokio::task::spawn_blocking({
            let volume = Arc::clone(&volume);
            move || {
                volume.link(number);
                volume.remove(number - 1);
            }
        });
        client
            .post_form(&server.endpoint, GRANT)
            .await
            .expect("a whole token");
        kubelet.await.expect("kubelet");
    }

    let mut sent = [0; 2];
    for request in server.requests() {
        let (_, assertion) = request.split_once("client_assertion=").expect("sent");
        let version = volume.tokens.iter().position(|token| token == assertion);
        sent[version.expect("one whole version")] += 1;
    }
    assert!(sent.iter().all(|count| *count > 0), "{sent:?}");
}

#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<u8>>>);

impl Write for Logs {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().expect("logs").extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for Logs {
    type Writer = Self;

    fn make_writer(&'a self) -> Self {
        self.clone()
    }
}

/// All log lines of this test binary, from every thread and level.
fn logs() -> &'static Logs {
    static LOGS: OnceLock<Logs> = OnceLock::new();
    LOGS.get_or_init(|| {
        let logs = Logs::default();
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(logs.clone())
            .init();
        logs
    })
}

#[tokio::test]
async fn no_credential_reaches_a_log_an_error_or_debug_output() {
    let logs = logs();
    let expired = jwt(r#"{"sub":"hidden-subject","exp":1}"#);
    let (_expired_directory, expired_auth) = assertion_file(&expired);
    let (_malformed_directory, malformed_auth) = assertion_file("hidden-malformed-assertion");
    let (_directory, assertion_auth) = assertion_file(ASSERTION);
    let basic = ClientAuth::ClientSecretBasic {
        client_secret: fixed("hidden-basic-secret"),
    };
    let server = Server::start(|request| {
        let body = serde_json::json!({"error": "invalid_client", "error_description": request});
        (401, body.to_string())
    })
    .await;
    let echo =
        Server::start(|request| (400, serde_json::json!({ "error": request }).to_string())).await;

    let rotated = Deployment::start("hidden-old-secret");
    rotated.rotate("hidden-new-secret");
    let broken = Deployment::start("hidden-kept-secret");
    broken.rotate(" ");

    let mut output = String::new();
    let clients = [
        rotated.client.clone(),
        broken.client.clone(),
        client(basic.clone()),
        client(assertion_auth.clone()),
        client(expired_auth.clone()),
        client(malformed_auth.clone()),
    ];
    for client in &clients {
        for endpoint in [&server.endpoint, &echo.endpoint] {
            let error = client.post_form(endpoint, GRANT).await.expect_err("failed");
            let source = std::error::Error::source(&error).map(ToString::to_string);
            output.push_str(&format!("{error} {error:?} {source:?} {client:?}\n"));
        }
    }
    output.push_str(&format!(
        "{basic:?} {assertion_auth:?} {expired_auth:?} {malformed_auth:?}"
    ));
    output.push_str(&String::from_utf8_lossy(&logs.0.lock().expect("logs")));

    assert!(output.contains("could not reread a refused client secret"));
    assert!(output.contains("egress.request"));
    for hidden in [
        "hidden-",
        ASSERTION,
        expired.as_str(),
        "aGlkZGVuL",
        "app+one%3A1:",
    ] {
        assert!(!output.contains(hidden), "{hidden} leaked");
    }
}
