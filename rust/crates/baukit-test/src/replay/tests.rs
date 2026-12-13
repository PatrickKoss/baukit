use super::*;

const KEY: &[u8] = b"0123456789abcdef0123456789abcdef";

fn cassette(key_id: &str) -> Cassette {
    Cassette {
        header: CassetteHeader {
            format: CASSETTE_FORMAT,
            baukit_version: "0.44.0".to_owned(),
            key_id: key_id.to_owned(),
            request_id: "req-1".to_owned(),
            subject_hash: None,
            recorded_at: jiff::Timestamp::UNIX_EPOCH,
            clock: Vec::new(),
        },
        entries: Vec::new(),
    }
}

#[test]
fn load_reads_a_cassette_written_with_the_same_key() {
    let redactor = Redactor::new(KEY, [], []);
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("req-1.ndjson");
    let written = cassette(redactor.key_id());
    std::fs::write(&path, written.to_ndjson().expect("encodes")).expect("write");
    assert_eq!(load(&path, &redactor).expect("loads"), written);
}

#[test]
fn load_refuses_a_cassette_from_another_key() {
    let redactor = Redactor::new(KEY, [], []);
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("req-1.ndjson");
    std::fs::write(&path, cassette("other").to_ndjson().expect("encodes")).expect("write");
    let error = load(&path, &redactor).expect_err("key differs");
    assert!(matches!(
        error,
        ReplayError::Cassette {
            source: CassetteError::KeyMismatch { .. },
            ..
        }
    ));
}
