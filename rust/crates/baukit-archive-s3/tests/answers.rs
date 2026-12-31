//! What each answer of a store becomes, without a real store.

use baukit_archive_s3::{ARCHIVE_DESTINATION, S3ArchiveStore};
use baukit_audit::{ArchiveError, ArchiveKey, ArchiveStore as _};
use bytes::Bytes;
use metrics_util::debugging::{DebugValue, DebuggingRecorder};

use crate::fake_s3::{FakeS3, SECRET, config};

const PART: &str = "HTTP/1.1 206 Partial Content\r\nContent-Length: 4\r\n\
                    Content-Range: bytes 0-3/10\r\nConnection: close\r\n\r\nabcd";
const HTML: &str = "<html><body>Not Found</body></html>";

fn key() -> ArchiveKey {
    ArchiveKey::new("chain/one").expect("key")
}

fn answer(status: &str, body: &str) -> String {
    let length = body.len();
    format!("HTTP/1.1 {status}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}")
}

fn s3_error(status: &str, code: &str) -> String {
    answer(
        status,
        &format!("<?xml version=\"1.0\"?><Error><Code>{code}</Code></Error>"),
    )
}

async fn read(answer: String) -> ArchiveError {
    let s3 = FakeS3::answering(answer).await;
    let read = s3.store.read_range(&key(), 0..4).await;
    read.expect_err("read fails")
}

async fn delete(answer: String) -> Result<(), ArchiveError> {
    FakeS3::answering(answer).await.store.delete(&key()).await
}

async fn put(answer: String) -> Result<(), ArchiveError> {
    let s3 = FakeS3::answering(answer).await;
    s3.store.put(&key(), Bytes::from_static(b"body")).await
}

#[tokio::test]
async fn only_no_such_key_means_absent() {
    let missing = || s3_error("404 Not Found", "NoSuchKey");
    assert!(matches!(read(missing()).await, ArchiveError::NotFound));
    delete(missing()).await.expect("already deleted");

    for other in [
        s3_error("404 Not Found", "NoSuchBucket"),
        answer("404 Not Found", HTML),
        answer("404 Not Found", ""),
    ] {
        let error = read(other.clone()).await;
        assert!(matches!(error, ArchiveError::Unexpected(_)), "{error:?}");
        let deleted = delete(other).await;
        assert!(
            matches!(deleted, Err(ArchiveError::Unexpected(_))),
            "{deleted:?}"
        );
    }
}

#[tokio::test]
async fn temporary_faults_are_unavailable() {
    for busy in [
        s3_error("503 Service Unavailable", "SlowDown"),
        s3_error("500 Internal Server Error", "InternalError"),
        s3_error("429 Too Many Requests", "TooManyRequests"),
        s3_error("400 Bad Request", "RequestTimeout"),
        s3_error("409 Conflict", "ConditionalRequestConflict"),
    ] {
        let s3 = FakeS3::answering(busy.clone()).await;
        let put = s3.store.put(&key(), Bytes::from_static(b"body")).await;
        assert!(matches!(put, Err(ArchiveError::Unavailable(_))), "{put:?}");
        assert_eq!(s3.requests().len(), 1);
        let error = read(busy.clone()).await;
        assert!(matches!(error, ArchiveError::Unavailable(_)), "{error:?}");
        let deleted = delete(busy).await;
        assert!(matches!(deleted, Err(ArchiveError::Unavailable(_))));
    }
}

#[tokio::test]
async fn an_unreachable_store_is_unavailable() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let endpoint = format!("http://{}", listener.local_addr().expect("address"));
    drop(listener);
    let store = S3ArchiveStore::new(&config(&endpoint)).expect("store");
    let read = store.read_range(&key(), 0..4).await;
    assert!(matches!(read, Err(ArchiveError::Unavailable(_))));
    let deleted = store.delete(&key()).await;
    assert!(matches!(deleted, Err(ArchiveError::Unavailable(_))));
    let put = store.put(&key(), Bytes::from_static(b"body")).await;
    assert!(matches!(put, Err(ArchiveError::Unavailable(_))));
}

#[tokio::test]
async fn a_put_never_replaces_an_object() {
    let s3 =
        FakeS3::answering("HTTP/1.1 200 OK\r\nETag: \"one\"\r\nContent-Length: 0\r\n\r\n").await;
    s3.store
        .put(&key(), Bytes::from_static(b"body"))
        .await
        .expect("put");
    let request = s3.requests().concat().to_ascii_lowercase();
    assert!(request.starts_with("put /audit/chain/one http/1.1\r\n"));
    assert!(request.contains("\r\nif-none-match: *\r\n"), "{request}");
    assert!(request.contains("\r\nx-amz-checksum-sha256: "), "{request}");

    let taken = put(s3_error("412 Precondition Failed", "PreconditionFailed")).await;
    assert!(matches!(taken, Err(ArchiveError::AlreadyExists)));
    let unsupported = put(s3_error("501 Not Implemented", "NotImplemented")).await;
    assert!(matches!(unsupported, Err(ArchiveError::Unexpected(_))));
}

#[tokio::test]
async fn a_200_error_body_on_put_or_delete_is_not_success() {
    let body = s3_error("200 OK", "InternalError");
    for failed in [put(body.clone()).await, delete(body).await] {
        assert!(
            matches!(failed, Err(ArchiveError::Unavailable(_))),
            "{failed:?}"
        );
    }
}

#[tokio::test]
async fn clock_skew_is_told_apart_from_a_refused_key() {
    let skewed = s3_error("403 Forbidden", "RequestTimeTooSkewed");
    let error = read(skewed).await;
    assert!(
        matches!(error, ArchiveError::Unavailable(_)),
        "expected Unavailable for RequestTimeTooSkewed, got {error:?}"
    );
}

#[tokio::test]
async fn a_short_or_wrong_read_is_an_error() {
    let cut = PART.trim_end_matches("cd").to_owned();
    let error = read(cut).await;
    assert!(matches!(error, ArchiveError::Unavailable(_)), "{error:?}");

    let clamped = PART
        .replace("Length: 4", "Length: 2")
        .replace("0-3/10", "0-1/2")
        .replace("abcd", "ab");
    let error = read(clamped).await;
    assert!(matches!(error, ArchiveError::OutOfRange), "{error:?}");

    let short = PART.replace("Length: 4", "Length: 2").replace("abcd", "ab");
    let ignored_range = answer("200 OK", "abcdefghij");
    let redirect = "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://127.0.0.1:9/\r\n\
                    Content-Length: 0\r\nConnection: close\r\n\r\n";
    for wrong in [short, ignored_range, redirect.to_owned()] {
        let error = read(wrong).await;
        assert!(matches!(error, ArchiveError::Unexpected(_)), "{error:?}");
    }
}

#[tokio::test]
async fn an_error_never_repeats_the_signed_request() {
    let body = format!(
        "<Error><Code>SignatureDoesNotMatch</Code><StringToSign>{SECRET}</StringToSign></Error>"
    );
    let error = read(answer("403 Forbidden", &body)).await;
    let ArchiveError::Denied(cause) = &error else {
        panic!("{error:?}");
    };
    assert_eq!(
        cause.to_string(),
        "the store answered with status 403 Forbidden and code SignatureDoesNotMatch"
    );
    assert!(!format!("{error:?}").contains(SECRET));
}

#[tokio::test]
async fn a_put_without_an_answer_is_sent_once() {
    let s3 = FakeS3::answering("").await;
    let put = s3.store.put(&key(), Bytes::from_static(b"body")).await;
    assert!(matches!(put, Err(ArchiveError::Unavailable(_))), "{put:?}");
    assert_eq!(s3.requests().len(), 1);
}

#[test]
fn a_refused_request_counts_with_its_outcome() {
    let recorder = DebuggingRecorder::new();
    metrics::with_local_recorder(&recorder, || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let refused = runtime.block_on(put(s3_error("403 Forbidden", "AccessDenied")));
        assert!(refused.is_err());
    });
    let counted: Vec<_> = recorder
        .snapshotter()
        .snapshot()
        .into_vec()
        .into_iter()
        .filter(|(key, .., value)| {
            key.key().name() == "egress_requests_total" && *value == DebugValue::Counter(1)
        })
        .map(|(key, ..)| {
            let labels = key.key().labels();
            labels
                .map(|label| (label.key().to_owned(), label.value().to_owned()))
                .collect::<Vec<_>>()
        })
        .collect();
    let labels = [
        ("destination", ARCHIVE_DESTINATION),
        ("status", "403"),
        ("outcome", "revoked"),
    ];
    assert_eq!(
        counted,
        [labels.map(|(name, value)| (name.to_owned(), value.to_owned()))]
    );
}

#[test]
fn requests_go_through_egress() {
    let recorder = DebuggingRecorder::new();
    metrics::with_local_recorder(&recorder, || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        runtime.block_on(async {
            let s3 = FakeS3::answering(PART).await;
            let part = s3.store.read_range(&key(), 0..4).await.expect("read");
            assert_eq!(part.bytes().as_ref(), b"abcd");
            assert_eq!(part.object_length(), 10);
            assert_eq!(s3.requests().len(), 1);
        });
    });
    let sent: u64 = recorder
        .snapshotter()
        .snapshot()
        .into_vec()
        .into_iter()
        .filter(|(key, ..)| {
            key.key().name() == "egress_requests_total"
                && key
                    .key()
                    .labels()
                    .any(|label| label.value() == ARCHIVE_DESTINATION)
        })
        .map(|(.., value)| match value {
            DebugValue::Counter(count) => count,
            _ => 0,
        })
        .sum();
    assert_eq!(sent, 1);
}
