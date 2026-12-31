# baukit-archive-s3

The `ArchiveStore` of [baukit-audit](../baukit-audit/README.md#the-archive-port) on S3 object storage, such as
AWS S3 or RustFS. The `object_store` crate signs the requests. [baukit-egress](../baukit-egress/README.md) sends
all of them, so timeouts, the address check, the circuit breaker and the egress metrics apply. The metric label
is `destination="audit-archive"` (`ARCHIVE_DESTINATION`).

```rust,no_run
use baukit_archive_s3::{S3ArchiveConfig, S3ArchiveStore, S3Credentials};
use baukit_audit::{ArchiveDigest, ArchiveKey, ArchiveStore as _};
use bytes::Bytes;

# async fn run(access_key: &str, secret_key: &str) -> Result<(), Box<dyn std::error::Error>> {
let store = S3ArchiveStore::new(&S3ArchiveConfig {
    endpoint: "http://rustfs.storage.svc:9000".parse()?,
    region: "us-east-1".to_owned(),
    bucket: "audit-archive".to_owned(),
    credentials: S3Credentials::new(access_key, secret_key),
})?;

let key = ArchiveKey::new("chain/0198c1/headers.v1")?;
let body = Bytes::from_static(b"archived entries");
let digest = ArchiveDigest::of(&body);
store.put(&key, body).await?;
store.read_verified(&key, &digest).await?;
# Ok(())
# }
```

The store reaches only the scheme, host and port of `endpoint`, which may be a private address. An object may
have 64 MiB and a request may take 60 seconds. `S3ArchiveStore::with_egress_options` takes other limits or the
root certificate of a private CA. `put` refuses a body over the response limit, because the store could not read
it back.

Each call sends one request, and the job around it decides about a second attempt. The crate reads no credentials from the environment and none from a metadata service.

## Time limits and late writes

With `S3ArchiveStore::new`, a request ends after 60 seconds, including 3 seconds at most for the DNS lookup and 5
for the connection. `with_egress_options` takes these limits from its options, and a shorter
`baukit-resilience` deadline of the caller ends a request sooner.

The limit ends the wait, not the write. A `put` that ended with `Unavailable` may have reached the store, which can
still store the object, also after a `delete` of the same key.

S3 limits when a signed request may arrive: within 15 minutes of its time stamp, by the clock of S3. Later it
answers `RequestTimeTooSkewed`. See
[Authenticating requests](https://docs.aws.amazon.com/AmazonS3/latest/API/sig-v4-authenticating-requests.html).
This does not limit how long S3 may take to store a request that arrived in time, and we found no source that does.
So there is no proven time after which a late write can no longer appear. Other stores choose their own limit for
the time stamp.

`object_store` can retry, and a retry after a lost answer would report the own object as `AlreadyExists`. This
crate turns its retries off, so `AlreadyExists` always comes from an earlier call. That can be an own call that
ended with `Unavailable`. `read_verified` tells whether the object is the same.

## What the bucket needs

- The rights `s3:PutObject`, `s3:GetObject`, `s3:DeleteObject` and `s3:ListBucket`. Without `s3:ListBucket`, S3
  answers `403` for an absent object, and the port reports `Denied` instead of `NotFound`.
- Support for `If-None-Match: *` on `PutObject`. It keeps a second write from replacing an object. A store that
  ignores the header would replace it. Run `check_archive_store_conformance` against a new kind of store.
- A decision about versions. In a bucket with versioning or Object Lock, `delete` only hides the object. The data
  stays until a lifecycle rule or the end of the lock removes the old version.

## Errors

Only the S3 code `NoSuchKey` becomes `NotFound`. Any other `404`, such as `NoSuchBucket` or the page of a proxy,
is `Unexpected`, also for `delete`. The cause inside `Denied`, `Unavailable` and `Unexpected` is an `S3Fault` with
the status and the S3 code. It leaves out the body, because S3 repeats the signed request there.

## Tests

`cargo test -p baukit-archive-s3 -- --include-ignored` also runs the contract against RustFS in Docker.
