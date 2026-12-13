use std::{fs, os::unix::fs::PermissionsExt as _, time::Duration};

use axum::{Router, http::StatusCode, routing::post};
use baukit_core::{
    capture::{CapturedBody, CassetteEntry, RawJob},
    clock::Timestamp,
};
use serde_json::{Value, json};
use tower::ServiceExt as _;

use super::*;

const KEY: &str = "0123456789abcdef0123456789abcdef-test-key";

fn redactor() -> Redactor {
    Redactor::new(KEY.as_bytes(), ["x-api-key"], ["email", "owner_id"])
}

fn pairs(headers: &[(&str, &str)]) -> Vec<(String, String)> {
    headers
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect()
}

fn config(directory: &std::path::Path) -> CaptureConfig {
    CaptureConfig {
        capture: true,
        directory: directory.to_path_buf(),
        key: Some(Secret::new(KEY.to_owned())),
        secret_headers: vec!["X-Api-Key".to_owned()],
        redact_fields: vec!["email".to_owned()],
        ..CaptureConfig::default()
    }
}

#[test]
fn the_four_credential_headers_are_always_redacted() {
    let headers = pairs(&[
        (
            "Authorization",
            "Bearer eyJhbGciOiJSUzI1NiJ9.eyJzdWIiOiJ1In0.sig",
        ),
        ("Cookie", "__Host-session=7f3c9a; theme=dark"),
        (
            "Set-Cookie",
            "__Host-session=7f3c9a; Path=/; Secure; HttpOnly",
        ),
        ("Proxy-Authorization", "Basic dXNlcjpwYXNz"),
        ("Accept", "application/json"),
    ]);
    let redacted = Redactor::new(KEY.as_bytes(), [], []).headers(&headers);
    assert_eq!(
        redacted,
        pairs(&[
            ("authorization", REDACTED),
            ("cookie", REDACTED),
            ("set-cookie", REDACTED),
            ("proxy-authorization", REDACTED),
            ("accept", "application/json"),
        ])
    );
}

#[test]
fn a_header_the_config_marks_secret_is_redacted() {
    let headers = pairs(&[("X-API-Key", "sk_live_51Hx"), ("X-Request-Id", "abc")]);
    assert_eq!(
        redactor().headers(&headers),
        pairs(&[("x-api-key", REDACTED), ("x-request-id", "abc")])
    );
}

#[test]
fn listed_json_fields_become_equal_keyed_hashes_at_any_depth() {
    let body = json!({
        "email": "ada@example.com",
        "profile": {"ownerId": "user-7", "nickname": "ada"},
        "contacts": [{"email": "ada@example.com"}, {"email": "bob@example.com"}],
    });
    let CapturedBody::Json { value } = redactor().body(body.to_string().as_bytes()) else {
        panic!("a JSON body stays JSON");
    };
    let text = value.to_string();
    assert!(
        !text.contains("ada@example.com") && !text.contains("user-7"),
        "{text}"
    );
    assert_eq!(value["profile"]["nickname"], "ada");
    assert_eq!(value["email"], value["contacts"][0]["email"]);
    assert_ne!(value["email"], value["contacts"][1]["email"]);
    let hash = value["email"].as_str().expect("a hash string");
    assert!(hash.starts_with(KEYED_HASH_PREFIX), "{hash}");
}

#[test]
fn the_keyed_hash_depends_on_the_key() {
    let other = Redactor::new(b"another-key-another-key-another-key", [], ["email"]);
    let body = br#"{"email":"ada@example.com"}"#;
    assert_ne!(redactor().body(body), other.body(body));
    assert_ne!(redactor().key_id(), other.key_id());
}

#[test]
fn a_body_that_is_not_json_keeps_only_length_and_hash() {
    let form = b"email=ada%40example.com&password=hunter2";
    let CapturedBody::Opaque { length, hash } = redactor().body(form) else {
        panic!("a form body is opaque");
    };
    assert_eq!(length, form.len());
    assert!(!hash.contains("hunter2"));
    assert_eq!(redactor().body(b""), CapturedBody::Empty);
}

#[test]
fn query_values_and_credentials_leave_the_target() {
    let target = redactor().target("https://user:pw@api.example.com/v1/send?token=abc&dry#frag");
    assert!(
        target.starts_with("https://api.example.com/v1/send?token=hmac-sha256:"),
        "{target}"
    );
    assert!(target.ends_with("&dry"), "{target}");
    assert!(!target.contains("abc") && !target.contains("pw") && !target.contains("frag"));
}

#[test]
fn capture_on_in_production_fails_to_start() {
    let directory = tempfile::tempdir().expect("tempdir");
    let error = CaptureLayer::from_config(&config(directory.path()), Environment::Production)
        .expect_err("production refuses capture");
    assert!(matches!(error, CaptureError::Production));
}

#[test]
fn capture_off_builds_no_layer_in_any_environment() {
    let directory = tempfile::tempdir().expect("tempdir");
    let off = CaptureConfig {
        capture: false,
        ..config(directory.path())
    };
    let layer = CaptureLayer::from_config(&off, Environment::Production).expect("off is fine");
    assert!(layer.is_none());
}

#[test]
fn a_short_key_fails_to_start() {
    let directory = tempfile::tempdir().expect("tempdir");
    let short = CaptureConfig {
        key: Some(Secret::new("short".to_owned())),
        ..config(directory.path())
    };
    let error = CaptureLayer::from_config(&short, Environment::Testing).expect_err("short key");
    assert!(matches!(error, CaptureError::MissingKey));
}

async fn handler(body: String) -> (StatusCode, String) {
    baukit_core::capture::record_subject("user-7");
    baukit_core::capture::record_job(RawJob {
        job_id: "job-1".to_owned(),
        job_type: "notify".to_owned(),
        payload: json!({"email": "ada@example.com", "kind": "welcome"}),
    });
    (StatusCode::CREATED, body)
}

fn app(layer: CaptureLayer) -> Router {
    Router::new().route("/items", post(handler)).layer(layer)
}

fn post_items(capture: bool) -> Request {
    let mut builder = Request::post("/items?draft=1")
        .header("content-type", "application/json")
        .header("authorization", "Bearer secret-token");
    if capture {
        builder = builder.header(CAPTURE_HEADER, "1");
    }
    builder
        .body(Body::from(r#"{"email":"ada@example.com","title":"hi"}"#))
        .expect("request")
}

fn cassettes(directory: &std::path::Path) -> Vec<PathBuf> {
    fs::read_dir(directory)
        .expect("read dir")
        .map(|entry| entry.expect("entry").path())
        .collect()
}

#[tokio::test]
async fn a_captured_request_writes_one_private_redacted_cassette() {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("cassettes");
    let layer = CaptureLayer::from_config(&config(&path), Environment::Testing)
        .expect("starts")
        .expect("capture is on");
    let key_id = layer.redactor().key_id().to_owned();
    let response = app(layer)
        .oneshot(post_items(true))
        .await
        .expect("response");
    assert_eq!(response.status(), StatusCode::CREATED);
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body");
    assert_eq!(&body[..], br#"{"email":"ada@example.com","title":"hi"}"#);

    let directory_mode = fs::metadata(&path).expect("dir").permissions().mode();
    assert_eq!(directory_mode & 0o777, 0o700);
    let files = cassettes(&path);
    assert_eq!(files.len(), 1, "{files:?}");
    assert_eq!(
        fs::metadata(&files[0]).expect("file").permissions().mode() & 0o777,
        0o600
    );
    let text = fs::read_to_string(&files[0]).expect("cassette");
    assert!(
        !text.contains("ada@example.com") && !text.contains("secret-token"),
        "{text}"
    );
    assert!(!text.contains("user-7"), "the subject is hashed");

    let cassette = Cassette::from_ndjson(&text, &key_id).expect("parses");
    assert!(cassette.header.subject_hash.is_some());
    let inbound = cassette.inbound().expect("inbound entry");
    assert_eq!(inbound.status, 201);
    assert!(inbound.target.starts_with("/items?draft=hmac-sha256:"));
    let job = cassette.jobs().next().expect("job entry");
    let CapturedBody::Json { value } = &job.payload else {
        panic!("job payloads are JSON");
    };
    assert_eq!(value["kind"], Value::from("welcome"));
    assert!(matches!(
        cassette.entries.last(),
        Some(CassetteEntry::Job(_))
    ));
}

#[tokio::test]
async fn a_request_without_the_header_is_not_captured() {
    let directory = tempfile::tempdir().expect("tempdir");
    let layer = CaptureLayer::from_config(&config(directory.path()), Environment::Testing)
        .expect("starts")
        .expect("capture is on");
    let response = app(layer)
        .oneshot(post_items(false))
        .await
        .expect("response");
    assert_eq!(response.status(), StatusCode::CREATED);
    assert!(cassettes(directory.path()).is_empty());
}

#[test]
fn the_purge_deletes_cassettes_older_than_the_retention() {
    let directory = tempfile::tempdir().expect("tempdir");
    let store = CassetteStore::open(directory.path(), Timestamp::now()).expect("opens");
    let cassette_path = directory.path().join("old.ndjson");
    fs::write(&cassette_path, "{}\n").expect("write");
    let other = directory.path().join("notes.txt");
    fs::write(&other, "keep").expect("write");
    let now = Timestamp::now();
    assert_eq!(store.purge_expired_at(now).expect("purge"), 0);
    let later = now + (CASSETTE_RETENTION + Duration::from_secs(60));
    assert_eq!(store.purge_expired_at(later).expect("purge"), 1);
    assert!(!cassette_path.exists() && other.exists());
}

#[test]
fn a_directory_symlink_is_refused() {
    let directory = tempfile::tempdir().expect("tempdir");
    let real = directory.path().join("real");
    fs::create_dir(&real).expect("dir");
    let link = directory.path().join("link");
    std::os::unix::fs::symlink(&real, &link).expect("symlink");
    let error = CassetteStore::open(&link, Timestamp::now()).expect_err("symlinks are refused");
    assert!(matches!(error, CassetteStoreError::Permissions { .. }));
}

#[test]
fn request_ids_with_path_characters_are_not_file_stems() {
    assert_eq!(file_stem("01HZX-req_9"), Some("01HZX-req_9"));
    assert_eq!(file_stem("../etc/passwd"), None);
    assert_eq!(file_stem(""), None);
}

fn cassette_for(request_id: &str, marker: &str) -> Cassette {
    Cassette {
        header: baukit_core::capture::CassetteHeader {
            format: baukit_core::capture::CASSETTE_FORMAT,
            baukit_version: "test".to_owned(),
            key_id: marker.to_owned(),
            request_id: request_id.to_owned(),
            subject_hash: None,
            recorded_at: Timestamp::now(),
            clock: Vec::new(),
        },
        entries: Vec::new(),
    }
}

#[test]
fn the_store_refuses_a_request_id_that_is_no_file_stem() {
    let directory = tempfile::tempdir().expect("tempdir");
    let store = CassetteStore::open(directory.path(), Timestamp::now()).expect("opens");
    for request_id in ["../escape", "a/b", "", "x.ndjson"] {
        assert!(matches!(
            store.path_for(request_id),
            Err(CassetteStoreError::InvalidRequestId)
        ));
        assert!(matches!(
            store.write(&cassette_for(request_id, "k")),
            Err(CassetteStoreError::InvalidRequestId)
        ));
    }
    assert!(!directory.path().with_file_name("escape.ndjson").exists());
    assert_eq!(cassettes(directory.path()).len(), 0);
}

#[test]
fn a_reused_request_id_keeps_the_first_cassette() {
    let directory = tempfile::tempdir().expect("tempdir");
    let store = CassetteStore::open(directory.path(), Timestamp::now()).expect("opens");
    let path = store
        .write(&cassette_for("req-1", "first"))
        .expect("first write");
    let error = store
        .write(&cassette_for("req-1", "second"))
        .expect_err("second write is refused");
    assert!(matches!(error, CassetteStoreError::Exists { .. }));
    let text = fs::read_to_string(&path).expect("read");
    assert!(text.contains("\"first\"") && !text.contains("\"second\""));
    let leftovers = fs::read_dir(directory.path()).expect("dir").count();
    assert_eq!(leftovers, 1, "no temporary file stays behind");
}

#[tokio::test]
async fn a_body_over_the_capture_limit_is_refused_and_not_stored() {
    let directory = tempfile::tempdir().expect("tempdir");
    let small = CaptureConfig {
        max_body_bytes: 8,
        ..config(directory.path())
    };
    let layer = CaptureLayer::from_config(&small, Environment::Testing)
        .expect("starts")
        .expect("capture is on");
    let response = app(layer)
        .oneshot(post_items(true))
        .await
        .expect("response");
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(cassettes(directory.path()).len(), 0);
}
