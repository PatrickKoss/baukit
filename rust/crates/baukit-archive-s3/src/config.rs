use std::fmt;

use url::Url;

/// Access key pair for the bucket. `Debug` shows neither part.
#[derive(Clone)]
pub struct S3Credentials {
    pub(crate) access_key_id: String,
    pub(crate) secret_access_key: String,
}

impl S3Credentials {
    /// A long-lived key pair. Temporary credentials with a session token are not supported.
    #[must_use]
    pub fn new(access_key_id: &str, secret_access_key: &str) -> Self {
        Self {
            access_key_id: access_key_id.to_owned(),
            secret_access_key: secret_access_key.to_owned(),
        }
    }
}

impl fmt::Debug for S3Credentials {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("S3Credentials(..)")
    }
}

/// Where the archive bucket is and how to sign for it.
#[derive(Clone, Debug)]
pub struct S3ArchiveConfig {
    /// Scheme, host and port of the S3 endpoint, without a path, such as `http://rustfs.storage.svc:9000`.
    pub endpoint: Url,
    /// The signing region. Stores without regions usually expect `us-east-1`.
    pub region: String,
    /// The bucket. It goes into the path of each request, not into the host name.
    pub bucket: String,
    /// The key pair that signs each request.
    pub credentials: S3Credentials,
}
