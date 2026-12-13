use serde_json::json;

use super::*;

fn sample() -> Cassette {
    Cassette {
        header: CassetteHeader {
            format: CASSETTE_FORMAT,
            baukit_version: "0.44.0".to_owned(),
            key_id: "k1".to_owned(),
            request_id: "req-1".to_owned(),
            subject_hash: Some("hmac-sha256:ab".to_owned()),
            recorded_at: jiff::Timestamp::UNIX_EPOCH,
            clock: Vec::new(),
        },
        entries: vec![
            CassetteEntry::Inbound(Exchange {
                method: "POST".to_owned(),
                target: "/items".to_owned(),
                request_headers: vec![("content-type".to_owned(), "application/json".to_owned())],
                request_body: CapturedBody::Json {
                    value: json!({"title": "x"}),
                },
                status: 201,
                response_headers: Vec::new(),
                response_body: CapturedBody::Empty,
                duration_ms: 3,
            }),
            CassetteEntry::Job(JobSnapshot {
                job_id: "j1".to_owned(),
                job_type: "send".to_owned(),
                payload: CapturedBody::Opaque {
                    length: 4,
                    hash: "h".to_owned(),
                },
            }),
        ],
    }
}

#[test]
fn ndjson_round_trips_with_the_header_first() {
    let cassette = sample();
    let text = cassette.to_ndjson().expect("encodes");
    let first = text.lines().next().expect("has a header line");
    assert!(first.contains("\"format\":1"), "{first}");
    assert_eq!(text.lines().count(), 3);
    assert_eq!(
        Cassette::from_ndjson(&text, "k1").expect("parses"),
        cassette
    );
}

#[test]
fn an_unknown_format_is_refused() {
    let text = "{\"format\":2,\"something\":\"new\"}\n";
    let error = Cassette::from_ndjson(text, "k1").expect_err("format 2 is unknown");
    assert!(matches!(error, CassetteError::UnknownFormat { found: 2 }));
}

#[test]
fn a_different_key_id_is_refused() {
    let text = sample().to_ndjson().expect("encodes");
    let error = Cassette::from_ndjson(&text, "k2").expect_err("key ids differ");
    assert!(
        matches!(error, CassetteError::KeyMismatch { ref found, .. } if found == "k1"),
        "{error:?}"
    );
}

#[test]
fn a_malformed_entry_names_its_line() {
    let mut text = sample().to_ndjson().expect("encodes");
    text.push_str("{not json}\n");
    let error = Cassette::from_ndjson(&text, "k1").expect_err("line 4 is broken");
    assert!(matches!(error, CassetteError::Malformed { line: 4, .. }));
}

#[tokio::test]
async fn recording_collects_only_inside_a_scope() {
    record_subject("outside");
    let handle = RecordingHandle::default();
    scope(handle.clone(), async {
        assert!(is_recording());
        record_subject("user-1");
        record_job(RawJob {
            job_id: "j1".to_owned(),
            job_type: "send".to_owned(),
            payload: json!({}),
        });
    })
    .await;
    assert!(!is_recording());
    let recording = handle.take();
    assert_eq!(recording.subject.as_deref(), Some("user-1"));
    assert_eq!(recording.jobs.len(), 1);
    assert!(handle.take().jobs.is_empty());
}
