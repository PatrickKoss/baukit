use baukit_archive_s3::{S3ArchiveStore, S3ArchiveStoreError, S3Credentials};
use baukit_audit::{ArchiveError, ArchiveKey, ArchiveStore as _};
use baukit_egress::EgressOptions;
use bytes::Bytes;

use crate::fake_s3::{SECRET, config};

const ENDPOINT: &str = "http://127.0.0.1:9000";

#[test]
fn an_endpoint_is_only_an_origin() {
    for endpoint in [
        "http://127.0.0.1:9000/bucket",
        "http://127.0.0.1:9000/?a=b",
        "http://user:password@127.0.0.1:9000",
        "data:text/plain,a",
    ] {
        let store =
            S3ArchiveStore::with_egress_options(&config(endpoint), EgressOptions::default());
        assert!(
            matches!(store, Err(S3ArchiveStoreError::EndpointParts)),
            "{endpoint}"
        );
    }
}

#[test]
fn empty_credentials_are_refused_and_no_others_are_looked_up() {
    let mut incomplete = config(ENDPOINT);
    incomplete.credentials = S3Credentials::new("", SECRET);
    let store = S3ArchiveStore::new(&incomplete);
    assert!(matches!(
        store,
        Err(S3ArchiveStoreError::Empty("access key id"))
    ));
}

#[test]
fn debug_output_hides_the_credentials() {
    let config = config(ENDPOINT);
    let store = S3ArchiveStore::new(&config).expect("store");
    let shown = format!("{config:?} {store:?}");
    assert!(!shown.contains(SECRET) && !shown.contains("archive-access-key"));
}

#[tokio::test]
async fn an_object_that_could_not_be_read_back_is_refused() {
    let options = EgressOptions::default()
        .with_max_response_bytes(4)
        .expect("limit");
    let store = S3ArchiveStore::with_egress_options(&config(ENDPOINT), options).expect("store");
    let key = ArchiveKey::new("chain/one").expect("key");
    let put = store.put(&key, Bytes::from_static(b"12345")).await;
    assert!(matches!(put, Err(ArchiveError::InvalidInput(_))));
}
