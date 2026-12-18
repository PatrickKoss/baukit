//! Consent policy rules and the service over an in-memory store.
use crate::memory;

use std::collections::BTreeSet;

use baukit_data_subject::consent::{
    ConsentChange, ConsentDecision, ConsentError, ConsentPolicy, ConsentRecord, ConsentService,
    ConsentSource, ConsentStore, InMemoryConsentStore, PolicyVersion, Purpose, current_consents,
    global_privacy_control,
};
use jiff::Timestamp;
use memory::{MemoryConsentStore, TestResult, policy, purpose, version};

fn at(second: i64) -> TestResult<Timestamp> {
    Ok(Timestamp::from_second(1_767_225_600 + second)?)
}

fn record(name: &str, decision: ConsentDecision, second: i64) -> TestResult<ConsentRecord> {
    Ok(ConsentRecord {
        purpose: purpose(name)?,
        decision,
        policy_version: version("2026-12")?,
        source: ConsentSource::User,
        recorded_at: at(second)?,
    })
}

fn purposes(names: &[&str]) -> TestResult<BTreeSet<Purpose>> {
    names.iter().map(|name| purpose(name)).collect()
}

#[test]
fn codes_reject_free_text() -> TestResult {
    let long = "a".repeat(65);
    for bad in ["", "Analytics", "jane@example.com", "a b", long.as_str()] {
        assert!(
            matches!(Purpose::new(bad), Err(ConsentError::InvalidPurpose)),
            "{bad}"
        );
        assert!(
            matches!(
                PolicyVersion::new(bad),
                Err(ConsentError::InvalidPolicyVersion)
            ),
            "{bad}"
        );
    }
    assert_eq!(purpose("ads.sale:v2-x_y")?.to_string(), "ads.sale:v2-x_y");
    assert_eq!(purpose(&"a".repeat(64))?.as_str().len(), 64);
    Ok(())
}

#[test]
fn current_keeps_the_latest_record_per_purpose() -> TestResult {
    let history = [
        record("analytics", ConsentDecision::Granted, 1)?,
        record("sale", ConsentDecision::Granted, 2)?,
        record("analytics", ConsentDecision::Withdrawn, 3)?,
        record("sale", ConsentDecision::Withdrawn, 4)?,
        record("sale", ConsentDecision::Granted, 4)?,
    ];
    let current = current_consents(&history);
    let summary: Vec<_> = current
        .iter()
        .map(|record| (record.purpose.as_str(), record.decision))
        .collect();
    assert_eq!(
        summary,
        [
            ("analytics", ConsentDecision::Withdrawn),
            ("sale", ConsentDecision::Granted)
        ]
    );
    assert!(current_consents(&[]).is_empty());
    Ok(())
}

#[test]
fn policy_configuration_is_validated() -> TestResult {
    let all = purposes(&["a", "b"])?;
    let none = BTreeSet::new;
    let invalid = [
        ConsentPolicy::new(version("1")?, all.clone(), purposes(&["c"])?, none()),
        ConsentPolicy::new(version("1")?, all.clone(), none(), purposes(&["c"])?),
        ConsentPolicy::new(
            version("1")?,
            all.clone(),
            purposes(&["a"])?,
            purposes(&["a"])?,
        ),
    ];
    for result in invalid {
        assert!(matches!(result, Err(ConsentError::InvalidPolicy(_))));
    }
    assert!(ConsentPolicy::new(version("1")?, all, purposes(&["a"])?, purposes(&["b"])?).is_ok());
    Ok(())
}

#[test]
fn exemptions_come_from_configuration() -> TestResult {
    let policy = policy()?;
    assert!(policy.permits(&[], &purpose("necessary")?));
    assert!(!policy.permits(&[], &purpose("analytics")?));
    let consentable: Vec<_> = policy.consentable().map(Purpose::as_str).collect();
    assert_eq!(consentable, ["analytics", "sale", "share"]);

    let nothing_exempt = ConsentPolicy::new(
        version("2026-12")?,
        purposes(&["necessary", "analytics"])?,
        BTreeSet::new(),
        BTreeSet::new(),
    )?;
    assert!(!nothing_exempt.permits(&[], &purpose("necessary")?));
    assert!(
        nothing_exempt
            .check(&purpose("necessary")?, &version("2026-12")?)
            .is_ok()
    );
    Ok(())
}

#[test]
fn permits_needs_a_grant_under_the_current_version() -> TestResult {
    let policy = policy()?;
    let analytics = purpose("analytics")?;
    let granted = [record("analytics", ConsentDecision::Granted, 1)?];
    assert!(policy.permits(&granted, &analytics));
    let mut old = granted;
    old[0].policy_version = version("2026-01")?;
    assert!(!policy.permits(&old, &analytics));
    let withdrawn = [record("analytics", ConsentDecision::Withdrawn, 2)?];
    assert!(!policy.permits(&withdrawn, &analytics));
    Ok(())
}

#[test]
fn check_rejects_unknown_exempt_and_stale() -> TestResult {
    let policy = policy()?;
    let current = version("2026-12")?;
    assert!(matches!(
        policy.check(&purpose("profiling")?, &current),
        Err(ConsentError::UnknownPurpose)
    ));
    assert!(matches!(
        policy.check(&purpose("necessary")?, &current),
        Err(ConsentError::ExemptPurpose)
    ));
    assert!(matches!(
        policy.check(&purpose("analytics")?, &version("2026-01")?),
        Err(ConsentError::StalePolicyVersion)
    ));
    assert!(policy.check(&purpose("analytics")?, &current).is_ok());
    Ok(())
}

#[test]
fn sec_gpc_header_values() {
    assert!(global_privacy_control(Some(b"1")));
    assert!(global_privacy_control(Some(b" 1 ")));
    for value in [&b"0"[..], b"", b"true", b"11", b"1,1"] {
        assert!(!global_privacy_control(Some(value)), "{value:?}");
    }
    assert!(!global_privacy_control(None));
}

#[test]
fn gpc_withdraws_only_covered_purposes_not_yet_withdrawn() -> TestResult {
    let policy = policy()?;
    let changes = policy.global_privacy_control_withdrawals(&[]);
    let names: Vec<_> = changes.iter().map(|c| c.purpose.as_str()).collect();
    assert_eq!(names, ["sale", "share"]);
    let current_version = version("2026-12")?;
    assert!(
        changes
            .iter()
            .all(|c| c.decision == ConsentDecision::Withdrawn
                && c.source == ConsentSource::GlobalPrivacyControl
                && c.policy_version == current_version)
    );

    let current = [
        record("sale", ConsentDecision::Withdrawn, 1)?,
        record("share", ConsentDecision::Granted, 1)?,
    ];
    let again = policy.global_privacy_control_withdrawals(&current);
    let names: Vec<_> = again.iter().map(|c| c.purpose.as_str()).collect();
    assert_eq!(names, ["share"]);
    Ok(())
}

#[tokio::test]
async fn decide_appends_history_and_returns_current() -> TestResult {
    let service = ConsentService::new(MemoryConsentStore::default(), policy()?);
    let analytics = purpose("analytics")?;
    let current_version = version("2026-12")?;
    service
        .decide(
            "alice",
            analytics.clone(),
            ConsentDecision::Granted,
            current_version.clone(),
            false,
            at(1)?,
        )
        .await?;
    let current = service
        .decide(
            "alice",
            analytics,
            ConsentDecision::Withdrawn,
            current_version,
            false,
            at(2)?,
        )
        .await?;
    assert_eq!(current.len(), 1);
    assert_eq!(current[0].decision, ConsentDecision::Withdrawn);
    let history = service.history("alice").await?;
    assert_eq!(history.len(), 2);
    assert_eq!(history[0].decision, ConsentDecision::Granted);
    assert_eq!(history[0].recorded_at, at(1)?);
    assert!(service.history("bob").await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn decide_rejects_policy_violations_without_writing() -> TestResult {
    let store = MemoryConsentStore::default();
    let service = ConsentService::new(store.clone(), policy()?);
    let stale = service
        .decide(
            "alice",
            purpose("analytics")?,
            ConsentDecision::Granted,
            version("2025-01")?,
            false,
            at(1)?,
        )
        .await;
    assert!(matches!(stale, Err(ConsentError::StalePolicyVersion)));
    let exempt = service
        .decide(
            "alice",
            purpose("necessary")?,
            ConsentDecision::Withdrawn,
            version("2026-12")?,
            false,
            at(1)?,
        )
        .await;
    assert!(matches!(exempt, Err(ConsentError::ExemptPurpose)));
    let gpc_grant = service
        .decide(
            "alice",
            purpose("sale")?,
            ConsentDecision::Granted,
            version("2026-12")?,
            true,
            at(1)?,
        )
        .await;
    assert!(matches!(
        gpc_grant,
        Err(ConsentError::ConflictsWithGlobalPrivacyControl)
    ));
    assert!(store.rows().is_empty());
    Ok(())
}

#[tokio::test]
async fn decide_with_gpc_records_the_opt_out_first() -> TestResult {
    let store = MemoryConsentStore::default();
    let service = ConsentService::new(store.clone(), policy()?);
    let current = service
        .decide(
            "alice",
            purpose("analytics")?,
            ConsentDecision::Granted,
            version("2026-12")?,
            true,
            at(1)?,
        )
        .await?;
    let summary: Vec<_> = current
        .iter()
        .map(|r| (r.purpose.as_str(), r.decision, r.source))
        .collect();
    assert_eq!(
        summary,
        [
            ("analytics", ConsentDecision::Granted, ConsentSource::User),
            (
                "sale",
                ConsentDecision::Withdrawn,
                ConsentSource::GlobalPrivacyControl
            ),
            (
                "share",
                ConsentDecision::Withdrawn,
                ConsentSource::GlobalPrivacyControl
            ),
        ]
    );
    let withdraw_sale = service
        .decide(
            "alice",
            purpose("sale")?,
            ConsentDecision::Withdrawn,
            version("2026-12")?,
            true,
            at(2)?,
        )
        .await?;
    assert_eq!(withdraw_sale.len(), 3);
    assert_eq!(
        store.rows().len(),
        3,
        "a withdrawal that repeats the stored one is not appended"
    );
    Ok(())
}

#[tokio::test]
async fn honouring_gpc_is_idempotent() -> TestResult {
    let store = MemoryConsentStore::default();
    let service = ConsentService::new(store.clone(), policy()?);
    assert_eq!(
        service
            .honour_global_privacy_control("alice", at(1)?)
            .await?,
        2
    );
    assert_eq!(
        service
            .honour_global_privacy_control("alice", at(2)?)
            .await?,
        0
    );
    service
        .decide(
            "alice",
            purpose("share")?,
            ConsentDecision::Granted,
            version("2026-12")?,
            false,
            at(3)?,
        )
        .await?;
    assert_eq!(
        service
            .honour_global_privacy_control("alice", at(4)?)
            .await?,
        1
    );
    assert_eq!(store.rows().len(), 4);
    assert!(store.rows().iter().all(|(owner, _)| owner == "alice"));
    Ok(())
}

#[tokio::test]
async fn store_failures_surface_as_errors() -> TestResult {
    let store = MemoryConsentStore::default();
    store.fail_writes();
    let service = ConsentService::new(store.clone(), policy()?);
    let result = service
        .decide(
            "alice",
            purpose("analytics")?,
            ConsentDecision::Granted,
            version("2026-12")?,
            false,
            at(1)?,
        )
        .await;
    assert!(matches!(result, Err(ConsentError::Store(_))));
    assert!(matches!(
        service.honour_global_privacy_control("alice", at(1)?).await,
        Err(ConsentError::Store(_))
    ));
    assert!(store.rows().is_empty());
    Ok(())
}

#[tokio::test]
async fn in_memory_erase_removes_only_that_account() -> TestResult {
    let store = InMemoryConsentStore::default();
    let service = ConsentService::new(store.clone(), policy()?);
    for account in ["alice", "bob"] {
        service
            .decide(
                account,
                purpose("analytics")?,
                ConsentDecision::Granted,
                version("2026-12")?,
                false,
                at(1)?,
            )
            .await?;
    }
    assert_eq!(store.erase("alice"), 1);
    assert!(service.history("alice").await?.is_empty());
    assert_eq!(service.history("bob").await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn in_memory_record_skips_a_repeated_decision() -> TestResult {
    let store = InMemoryConsentStore::default();
    let change = |decision, policy_version: &str| -> TestResult<ConsentChange> {
        Ok(ConsentChange {
            purpose: purpose("analytics")?,
            decision,
            policy_version: version(policy_version)?,
            source: ConsentSource::User,
        })
    };
    let grant = [change(ConsentDecision::Granted, "2026-12")?];
    assert_eq!(store.record("alice", &grant, at(1)?).await?, 1);
    assert_eq!(store.record("alice", &grant, at(2)?).await?, 0);
    assert_eq!(store.record("bob", &grant, at(3)?).await?, 1);
    let regrant = change(ConsentDecision::Granted, "2027-01")?;
    assert_eq!(store.record("alice", &[regrant], at(4)?).await?, 1);
    assert_eq!(store.rows().len(), 3);
    Ok(())
}

#[tokio::test]
async fn the_memory_store_records_to_the_microsecond_like_postgres() -> TestResult {
    let store = InMemoryConsentStore::default();
    let change = ConsentChange {
        purpose: purpose("analytics")?,
        decision: ConsentDecision::Granted,
        policy_version: version("2026-12")?,
        source: ConsentSource::User,
    };
    let at = Timestamp::new(1_800_000_000, 123_456_789)?;
    store.record("account-1", &[change], at).await?;

    let history = store.history("account-1").await?;
    let recorded: Vec<i32> = history
        .iter()
        .map(|record| record.recorded_at.subsec_nanosecond())
        .collect();
    assert_eq!(recorded, vec![123_456_000]);
    Ok(())
}
