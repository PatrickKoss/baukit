//! The contract of the port against a real S3 server.

use std::{
    pin::Pin,
    time::{Duration, Instant},
};

use baukit_archive_s3::{S3ArchiveConfig, S3ArchiveStore, S3Credentials};
use baukit_audit::{ArchiveError, ArchiveKey, ArchiveStore as _, check_archive_store_conformance};
use baukit_egress::{AddressPolicy, AllowedEndpoint, EgressOptions, EgressRequest, GuardedClient};
use baukit_test::StartContainer as _;
use bytes::Bytes;
use http::Method;
use object_store::{
    ClientOptions,
    aws::AmazonS3Builder,
    client::{
        HttpClient, HttpConnector, HttpError, HttpErrorKind, HttpRequest, HttpResponse, HttpService,
    },
    path::Path,
    signer::Signer as _,
};
use testcontainers::{ContainerAsync, GenericImage, ImageExt as _, core::IntoContainerPort as _};
use url::Url;
use uuid::Uuid;

const RUSTFS_IMAGE: &str = "rustfs/rustfs";
const RUSTFS_TAG: &str =
    "1.0.7@sha256:69bd3c4d8d79b74723bfd68c9fbd9085155d4d4b44a5a136d87502f3075cc68c";
const S3_PORT: u16 = 9000;
const REGION: &str = "us-east-1";
const BUCKET: &str = "audit-archive";
const ACCESS_KEY_FILE: &str = "/credentials/username";
const SECRET_KEY_FILE: &str = "/credentials/password";
const READY_TIMEOUT: Duration = Duration::from_secs(60);
const POLL_INTERVAL: Duration = Duration::from_millis(250);

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct RustFs {
    container: ContainerAsync<GenericImage>,
    config: S3ArchiveConfig,
}

impl RustFs {
    async fn start() -> TestResult<Self> {
        let access_key = Uuid::new_v4().simple().to_string();
        let secret_key = Uuid::new_v4().simple().to_string();
        let container = GenericImage::new(RUSTFS_IMAGE, RUSTFS_TAG)
            .with_exposed_port(S3_PORT.tcp())
            .with_copy_to(ACCESS_KEY_FILE, access_key.clone().into_bytes())
            .with_copy_to(SECRET_KEY_FILE, secret_key.clone().into_bytes())
            .with_env_var("RUSTFS_ACCESS_KEY_FILE", ACCESS_KEY_FILE)
            .with_env_var("RUSTFS_SECRET_KEY_FILE", SECRET_KEY_FILE)
            .with_env_var("RUSTFS_REGION", REGION)
            .with_env_var("RUSTFS_OBS_LOG_DIRECTORY", "")
            .with_labels(baukit_test::container_labels())
            .start_container()
            .await?;
        let host = container.get_host().await?;
        let port = container.get_host_port_ipv4(S3_PORT).await?;
        let config = S3ArchiveConfig {
            endpoint: Url::parse(&format!("http://{host}:{port}"))?,
            region: REGION.to_owned(),
            bucket: BUCKET.to_owned(),
            credentials: S3Credentials::new(&access_key, &secret_key),
        };
        let rustfs = Self { container, config };
        rustfs.create_bucket(&access_key, &secret_key).await?;
        Ok(rustfs)
    }

    async fn create_bucket(&self, access_key: &str, secret_key: &str) -> TestResult {
        let endpoint = &self.config.endpoint;
        let signer = AmazonS3Builder::new()
            .with_endpoint(endpoint.as_str().trim_end_matches('/'))
            .with_allow_http(true)
            .with_region(REGION)
            .with_bucket_name(BUCKET)
            .with_access_key_id(access_key)
            .with_secret_access_key(secret_key)
            .with_http_connector(NoRequests)
            .build()?;
        let bucket = signer
            .signed_url(Method::PUT, &Path::default(), READY_TIMEOUT)
            .await?;
        let policy = AddressPolicy::OnlyEndpoint(AllowedEndpoint::from_url(endpoint)?);
        let options = EgressOptions::default()
            .with_policy(policy)
            .without_circuit_breaker();
        let client = GuardedClient::new("rustfs-setup", options)?;
        let started = Instant::now();
        while let Err(error) = client
            .execute(EgressRequest::new(Method::PUT, bucket.clone()))
            .await
        {
            if started.elapsed() > READY_TIMEOUT {
                return Err(error.into());
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
        Ok(())
    }
}

/// `object_store` asks for an HTTP client to build a signer, which sends nothing.
#[derive(Debug)]
struct NoRequests;

impl HttpConnector for NoRequests {
    fn connect(&self, _options: &ClientOptions) -> object_store::Result<HttpClient> {
        Ok(HttpClient::new(Self))
    }
}

impl HttpService for NoRequests {
    fn call<'a, 'async_trait>(
        &'a self,
        _request: HttpRequest,
    ) -> Pin<Box<dyn Future<Output = Result<HttpResponse, HttpError>> + Send + 'async_trait>>
    where
        'a: 'async_trait,
        Self: 'async_trait,
    {
        let refused = std::io::Error::other("the signer sends no requests");
        Box::pin(async { Err(HttpError::new(HttpErrorKind::Unknown, refused)) })
    }
}

#[tokio::test]
#[ignore = "requires Docker"]
async fn rustfs_keeps_the_contract() -> TestResult {
    let rustfs = RustFs::start().await?;
    let store = S3ArchiveStore::new(&rustfs.config)?;
    check_archive_store_conformance(&store).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker"]
async fn a_wrong_setup_or_a_stopped_server_is_never_an_absent_object() -> TestResult {
    let rustfs = RustFs::start().await?;
    let key = ArchiveKey::new("chain/one")?;

    let mut other_bucket = rustfs.config.clone();
    other_bucket.bucket = "no-such-bucket".to_owned();
    let store = S3ArchiveStore::new(&other_bucket)?;
    let read = store.read_range(&key, 0..1).await;
    assert!(matches!(read, Err(ArchiveError::Unexpected(_))), "{read:?}");
    let deleted = store.delete(&key).await;
    assert!(
        matches!(deleted, Err(ArchiveError::Unexpected(_))),
        "{deleted:?}"
    );
    let put = store.put(&key, Bytes::from_static(b"body")).await;
    assert!(matches!(put, Err(ArchiveError::Unexpected(_))), "{put:?}");

    let mut other_secret = rustfs.config.clone();
    other_secret.credentials = S3Credentials::new("someone", "something-else");
    let read = S3ArchiveStore::new(&other_secret)?
        .read_range(&key, 0..1)
        .await;
    assert!(matches!(read, Err(ArchiveError::Denied(_))), "{read:?}");

    let store = S3ArchiveStore::new(&rustfs.config)?;
    rustfs.container.stop().await?;
    let read = store.read_range(&key, 0..1).await;
    assert!(
        matches!(read, Err(ArchiveError::Unavailable(_))),
        "{read:?}"
    );
    let deleted = store.delete(&key).await;
    assert!(
        matches!(deleted, Err(ArchiveError::Unavailable(_))),
        "{deleted:?}"
    );
    Ok(())
}
