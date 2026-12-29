use std::{fmt, ops::Range, time::Duration};

use baukit_audit::{ArchiveError, ArchiveKey, ArchivePart, ArchiveStore};
use baukit_egress::{
    AddressPolicy, AllowedEndpoint, AllowedEndpointError, EgressClientError, EgressOptions,
    EgressOptionsError, GuardedClient,
};
use bytes::Bytes;
use object_store::{
    GetOptions, ObjectStore as _, ObjectStoreExt as _, PutMode, PutOptions, PutPayload,
    RetryConfig,
    aws::{AmazonS3, AmazonS3Builder, Checksum},
    path::Path,
};
use url::Url;

use crate::{config::S3ArchiveConfig, connector::EgressConnector, fault::S3Fault};

/// The egress destination name, used as the `destination` metric label.
pub const ARCHIVE_DESTINATION: &str = "audit-archive";

const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_OBJECT_BYTES: usize = 64 * 1024 * 1024;
const ERROR_BODY_LIMIT: usize = 4096;

/// An [`ArchiveStore`] in one S3 bucket.
///
/// Each call sends one request and never retries by itself. A key is written once: `put` asks the
/// store to refuse a taken key with `If-None-Match`.
pub struct S3ArchiveStore {
    store: AmazonS3,
    max_object_bytes: usize,
}

impl fmt::Debug for S3ArchiveStore {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("S3ArchiveStore")
            .field("max_object_bytes", &self.max_object_bytes)
            .finish_non_exhaustive()
    }
}

/// An [`S3ArchiveStore`] that could not be built.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum S3ArchiveStoreError {
    /// The endpoint has a path, a query or credentials, or no host.
    #[error("the archive endpoint must be only a scheme, a host and a port")]
    EndpointParts,
    /// The region, the bucket or a part of the credentials is empty.
    #[error("the archive setting {0} is empty")]
    Empty(&'static str),
    /// The endpoint is not an allowed operator endpoint.
    #[error("the archive endpoint is not allowed")]
    Endpoint(#[source] AllowedEndpointError),
    /// The egress options are invalid.
    #[error("the archive egress options are invalid")]
    Options(#[source] EgressOptionsError),
    /// The egress client could not be built.
    #[error("the archive egress client could not be built")]
    Client(#[source] EgressClientError),
    /// `object_store` refused the configuration.
    #[error("the archive configuration is invalid")]
    Config(#[source] object_store::Error),
}

impl S3ArchiveStore {
    /// A store that may reach exactly the endpoint of `config`, also on a private address.
    ///
    /// Objects may have up to 64 MiB and a request up to 60 seconds.
    ///
    /// # Errors
    ///
    /// Returns [`S3ArchiveStoreError`] when `config` is incomplete or its endpoint is not allowed.
    pub fn new(config: &S3ArchiveConfig) -> Result<Self, S3ArchiveStoreError> {
        let endpoint =
            AllowedEndpoint::from_url(&config.endpoint).map_err(S3ArchiveStoreError::Endpoint)?;
        let options = EgressOptions::default()
            .with_policy(AddressPolicy::OnlyEndpoint(endpoint))
            .with_request_timeout(REQUEST_TIMEOUT)
            .and_then(|options| options.with_max_response_bytes(MAX_OBJECT_BYTES))
            .map_err(S3ArchiveStoreError::Options)?;
        Self::with_egress_options(config, options)
    }

    /// A store with the caller's egress options, for example with the root certificate of a private CA.
    ///
    /// The response limit of `options` is also the largest object that `put` accepts.
    ///
    /// # Errors
    ///
    /// Returns [`S3ArchiveStoreError`] when `config` is incomplete or the client cannot be built.
    pub fn with_egress_options(
        config: &S3ArchiveConfig,
        options: EgressOptions,
    ) -> Result<Self, S3ArchiveStoreError> {
        check(config)?;
        let max_object_bytes = options.max_response_bytes();
        let options = options
            .with_named_host(&config.endpoint)
            .with_error_body_limit(ERROR_BODY_LIMIT.min(max_object_bytes))
            .map_err(S3ArchiveStoreError::Options)?;
        let client = GuardedClient::new(ARCHIVE_DESTINATION, options)
            .map_err(S3ArchiveStoreError::Client)?;
        let store = AmazonS3Builder::new()
            .with_endpoint(config.endpoint.as_str().trim_end_matches('/'))
            .with_allow_http(config.endpoint.scheme() == "http")
            .with_region(&config.region)
            .with_bucket_name(&config.bucket)
            .with_access_key_id(&config.credentials.access_key_id)
            .with_secret_access_key(&config.credentials.secret_access_key)
            .with_checksum_algorithm(Checksum::SHA256)
            .with_disable_bulk_delete(true)
            .with_retry(RetryConfig {
                max_retries: 0,
                ..RetryConfig::default()
            })
            .with_http_connector(EgressConnector::new(client))
            .build()
            .map_err(S3ArchiveStoreError::Config)?;
        Ok(Self {
            store,
            max_object_bytes,
        })
    }
}

impl ArchiveStore for S3ArchiveStore {
    async fn put(&self, key: &ArchiveKey, body: Bytes) -> Result<(), ArchiveError> {
        if body.is_empty() {
            return Err(ArchiveError::InvalidInput("archive body is empty"));
        }
        if body.len() > self.max_object_bytes {
            return Err(ArchiveError::InvalidInput(
                "archive body is larger than the response limit, so it could not be read back",
            ));
        }
        let create = PutOptions::from(PutMode::Create);
        self.store
            .put_opts(&path(key), PutPayload::from_bytes(body), create)
            .await
            .map_err(|error| archive_error(&error))?;
        Ok(())
    }

    async fn read_range(
        &self,
        key: &ArchiveKey,
        range: Range<u64>,
    ) -> Result<ArchivePart, ArchiveError> {
        if range.is_empty() {
            return Err(ArchiveError::InvalidInput("archive range is empty"));
        }
        let options = GetOptions::new().with_range(Some(range.clone()));
        let answer = self
            .store
            .get_opts(&path(key), options)
            .await
            .map_err(|error| archive_error(&error))?;
        let object_length = answer.meta.size;
        let bytes = answer
            .bytes()
            .await
            .map_err(|error| archive_error(&error))?;
        ArchivePart::new(&range, object_length, bytes)
    }

    async fn delete(&self, key: &ArchiveKey) -> Result<(), ArchiveError> {
        let deleted = self.store.delete(&path(key)).await;
        match deleted.map_err(|error| archive_error(&error)) {
            Ok(()) | Err(ArchiveError::NotFound) => Ok(()),
            Err(error) => Err(error),
        }
    }
}

fn path(key: &ArchiveKey) -> Path {
    Path::from(key.as_str())
}

fn archive_error(error: &object_store::Error) -> ArchiveError {
    S3Fault::of(error).into_archive_error()
}

fn check(config: &S3ArchiveConfig) -> Result<(), S3ArchiveStoreError> {
    if !is_origin(&config.endpoint) {
        return Err(S3ArchiveStoreError::EndpointParts);
    }
    let required = [
        ("region", &config.region),
        ("bucket", &config.bucket),
        ("access key id", &config.credentials.access_key_id),
        ("secret access key", &config.credentials.secret_access_key),
    ];
    match required.iter().find(|(_, value)| value.is_empty()) {
        Some((name, _)) => Err(S3ArchiveStoreError::Empty(name)),
        None => Ok(()),
    }
}

fn is_origin(endpoint: &Url) -> bool {
    endpoint.has_host()
        && endpoint.path() == "/"
        && endpoint.query().is_none()
        && endpoint.fragment().is_none()
        && endpoint.username().is_empty()
        && endpoint.password().is_none()
}
