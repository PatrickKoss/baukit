use super::*;
use serde_json::json;

const PEERS_JSON: &str = r#"{
  "schemaVersion": 1,
  "peers": [
    {
      "id": "alpha",
      "displayName": "Alpha",
      "emits": ["alpha.activity.completed"],
      "accepts": ["beta.activity.completed"],
      "rewardModes": ["native"],
      "scheme": "alpha"
    },
    {
      "id": "beta",
      "displayName": "Beta",
      "emits": ["beta.activity.completed"],
      "accepts": ["alpha.activity.completed"],
      "rewardModes": ["native"],
      "scheme": "beta"
    }
  ]
}"#;

#[test]
fn request_lifetime_is_ten_minutes() {
    assert_eq!(SUITE_REQUEST_LIFETIME_SECONDS, 600);
}

#[test]
fn peer_registry_settings_with_dev_scheme_preserves_fields_and_toggles_dev_returns() {
    let base = PeerRegistrySettings::default()
        .with_public_urls("https://alpha.example/api/v1", "https://alpha.example");

    let enabled = base.with_dev_scheme(true);
    assert!(enabled.allow_dev_scheme);
    assert_eq!(
        enabled.public_api_url.as_deref(),
        Some("https://alpha.example/api/v1")
    );
    assert_eq!(
        enabled.public_web_url.as_deref(),
        Some("https://alpha.example")
    );

    let disabled = enabled.clone().with_dev_scheme(false);
    assert!(!disabled.allow_dev_scheme);
    assert_eq!(
        disabled.public_api_url.as_deref(),
        Some("https://alpha.example/api/v1")
    );

    let dev_registry = PeerRegistry::new("alpha", PEERS_JSON, enabled).expect("registry");
    assert_eq!(
        dev_registry.public_api_url(),
        Some("https://alpha.example/api/v1")
    );
    assert!(
        dev_registry
            .validate_return_url("alpha-dev://suite/linked")
            .is_ok()
    );

    let prod_registry = PeerRegistry::new("alpha", PEERS_JSON, disabled).expect("registry");
    assert_eq!(
        prod_registry.validate_return_url("alpha-dev://suite/linked"),
        Err(SuiteDataError::ReturnUrlInvalid)
    );

    let unconfigured =
        PeerRegistry::new("alpha", PEERS_JSON, PeerRegistrySettings::default()).expect("registry");
    assert_eq!(unconfigured.public_api_url(), None);
}

#[test]
fn configured_url_rejects_each_disallowed_component_individually() {
    assert_eq!(
        configured_url("https://alpha.example/api/", false, false, "alpha"),
        Ok("https://alpha.example/api".to_owned())
    );
    for (url, allow_loopback, origin_only) in [
        ("mailto:user@alpha.example", false, false),
        ("https://user@alpha.example", false, false),
        ("https://:secret@alpha.example", false, false),
        ("https://alpha.example?next=1", false, false),
        ("https://alpha.example#section", false, false),
        ("https://alpha.example/subpath", false, true),
        ("http://alpha.example", true, false),
        ("http://localhost", false, false),
    ] {
        assert_eq!(
            configured_url(url, allow_loopback, origin_only, "alpha"),
            Err(SuiteDataError::InvalidUrl("alpha".to_owned())),
            "{url}"
        );
    }
}

#[test]
fn validate_authorize_url_rejects_authority_at_spaces_controls_and_backslashes() {
    assert!(validate_authorize_url("https://alpha.example/consent/beta", false, "beta").is_ok());
    for invalid in [
        "https://user@alpha.example/consent/beta",
        "https://alpha.example/consent beta",
        "https://alpha.example/consent\x07beta",
        "https://alpha.example/consent\\beta",
    ] {
        assert_eq!(
            validate_authorize_url(invalid, false, "beta"),
            Err(SuiteDataError::InvalidUrl("beta".to_owned())),
            "{invalid:?}"
        );
    }
}

#[test]
fn validate_inbound_accepts_the_exact_future_signature_window_boundary() {
    let catalog = PayloadCatalog::from_json(include_str!(
        "../../../../../fixtures/suite-events/v1/catalog.json"
    ))
    .expect("catalog");
    let now = Timestamp::from_second(1_700_000_000).expect("timestamp");
    let link = SuiteLink {
        id: Uuid::now_v7(),
        user_id: Uuid::now_v7(),
        peer_app: "beta".to_owned(),
        role: LinkRole::Initiator,
        remote_link_id: Uuid::now_v7(),
        remote_subject: "sender-subject".to_owned(),
        remote_display_name: None,
        suite_subject: None,
        status: LinkStatus::Active,
        secret: EncryptedPayload {
            ciphertext: vec![1],
            nonce: vec![2],
            ring: "suite".to_owned(),
            key_version: 1,
            record_id: Uuid::now_v7(),
        },
        sends: Vec::new(),
        receives: vec!["beta.activity.completed".to_owned()],
        share_xp: true,
        reward_mode: RewardMode::Native,
        delivery_health: DeliveryHealth::Healthy,
        consecutive_failures: 0,
        next_probe_at: None,
        failed_probes: 0,
        last_delivery_at: None,
        last_failure_at: None,
        last_failure_code: None,
        last_received_at: None,
        created_at: now,
        updated_at: now,
        revoked_at: None,
    };
    let at_boundary = SuiteEvent {
        event_type: "beta.activity.completed".to_owned(),
        natural_key: "boundary".to_owned(),
        occurred_at: now + SignedDuration::from_secs(SIGNATURE_WINDOW_SECONDS),
        payload: json!({"activityId": link.id, "minutes": 10})
            .as_object()
            .expect("map")
            .clone(),
    }
    .envelope("sender-subject", "beta");

    for replay in [false, true] {
        assert!(validate_inbound(&catalog, &at_boundary, &link, now, replay).is_ok());
    }

    let past_boundary = EventEnvelope {
        occurred_at: now + SignedDuration::from_secs(SIGNATURE_WINDOW_SECONDS + 1),
        ..at_boundary
    };
    assert_eq!(
        validate_inbound(&catalog, &past_boundary, &link, now, true),
        Err(InboundValidationError::FutureOccurrence)
    );
}

#[test]
fn suite_subject_rejects_each_invalid_domain_claim_and_value() {
    let valid_claims = json!({"suite_sub": "user-17"})
        .as_object()
        .expect("map")
        .clone();
    for (domain, claim) in [
        ("", "suite_sub"),
        (" suite-local", "suite_sub"),
        ("suite-local ", "suite_sub"),
        ("suite|local", "suite_sub"),
        ("suite\x07local", "suite_sub"),
        ("suite-local", ""),
    ] {
        assert_eq!(
            suite_subject(Some(domain), Some(claim), &valid_claims),
            Err(SuiteDataError::SubjectInvalid),
            "domain={domain:?} claim={claim:?}"
        );
    }

    for invalid_value in [json!(""), json!("user\x0717"), json!(42)] {
        let mut claims = Map::new();
        claims.insert("suite_sub".to_owned(), invalid_value.clone());
        assert_eq!(
            suite_subject(Some("suite-local"), Some("suite_sub"), &claims),
            Err(SuiteDataError::SubjectInvalid),
            "value={invalid_value:?}"
        );
    }
}

#[test]
fn shared_suite_subject_rejects_each_malformed_side_independently() {
    for (initiator, authorizer) in [
        ("|user", "dom|user"),
        ("dom|user", "|user"),
        ("dom|", "dom|user"),
        ("dom|user", "dom|"),
        ("dom|us\x07er", "dom|user"),
        ("dom|user", "dom|us\x07er"),
        (" dom|user", "dom|user"),
        ("dom|user", " dom|user"),
    ] {
        assert_eq!(
            shared_suite_subject(Some(initiator), Some(authorizer)),
            Err(SuiteDataError::SubjectInvalid),
            "initiator={initiator:?} authorizer={authorizer:?}"
        );
    }
}

#[test]
fn validate_return_url_rejects_each_invalid_url_and_origin_component() {
    for (url, origin) in [
        (
            "https://user@alpha.example/suite/linked",
            "https://alpha.example",
        ),
        (
            "https://:secret@alpha.example/suite/linked",
            "https://alpha.example",
        ),
        (
            "https://alpha.example/suite/linked",
            "https://user@alpha.example",
        ),
        (
            "https://alpha.example/suite/linked",
            "https://:secret@alpha.example",
        ),
        (
            "https://alpha.example/suite/linked",
            "https://alpha.example/subpath",
        ),
        (
            "https://alpha.example/suite/linked",
            "https://alpha.example?a=1",
        ),
        (
            "https://alpha.example/suite/linked",
            "https://alpha.example#frag",
        ),
    ] {
        assert_eq!(
            validate_return_url(url, origin, "alpha", false),
            Err(SuiteDataError::ReturnUrlInvalid),
            "url={url} origin={origin}"
        );
    }
}
