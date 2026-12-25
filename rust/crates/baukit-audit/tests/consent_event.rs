//! Builds the `consent_changed` payload by hand from the README's encoding rules.
use baukit_audit::{AuditEvent, Code, ConsentChange, DataClass, SubjectRef, payload_bytes};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn lp(out: &mut Vec<u8>, value: &str) -> TestResult {
    let len = u32::try_from(value.len())?;
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(value.as_bytes());
    Ok(())
}

fn present(out: &mut Vec<u8>, name: &str, value: &str) -> TestResult {
    lp(out, name)?;
    out.push(1);
    lp(out, value)
}

#[test]
fn consent_changed_follows_the_documented_encoding() -> Result<(), Box<dyn std::error::Error>> {
    let subject = Uuid::parse_str("0190a4c2-7e11-7c3a-9f00-00000000a11c")?;
    let event = AuditEvent::ConsentChanged {
        subject: SubjectRef::from_uuid(subject),
        purpose: Code::new("analytics")?,
        policy_version: Code::new("2026-11")?,
        change: ConsentChange::Withdrawn,
        given_at: Some("2026-11-20T08:30:00.25Z".parse()?),
    };
    let mut expected = Vec::new();
    lp(&mut expected, "baukit-audit/payload/v1")?;
    lp(&mut expected, "consent_changed")?;
    present(
        &mut expected,
        "subject",
        "0190a4c2-7e11-7c3a-9f00-00000000a11c",
    )?;
    present(&mut expected, "purpose", "analytics")?;
    present(&mut expected, "policy_version", "2026-11")?;
    present(&mut expected, "change", "withdrawn")?;
    present(&mut expected, "given_at", "2026-11-20T08:30:00.25Z")?;
    assert_eq!(payload_bytes(&event)?, expected);
    assert_eq!(event.data_class(), DataClass::Consent);
    assert_eq!(event.subject(), Some(SubjectRef::from_uuid(subject)));
    Ok(())
}

#[test]
fn consent_changed_round_trips_through_json() -> Result<(), Box<dyn std::error::Error>> {
    let json = serde_json::json!({
        "type": "consent_changed",
        "subject": "0190a4c2-7e11-7c3a-9f00-00000000a11c",
        "purpose": "sale",
        "policy_version": "v1",
        "change": "granted"
    });
    let event: AuditEvent = serde_json::from_value(json.clone())?;
    assert_eq!(serde_json::to_value(&event)?, json);
    let bad = serde_json::json!({
        "type": "consent_changed",
        "subject": "0190a4c2-7e11-7c3a-9f00-00000000a11c",
        "purpose": "Jane Doe",
        "policy_version": "v1",
        "change": "granted"
    });
    assert!(serde_json::from_value::<AuditEvent>(bad).is_err());
    Ok(())
}
