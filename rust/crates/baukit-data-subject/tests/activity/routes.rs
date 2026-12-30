//! `GET /me/activity` over an in-memory feed.
use std::{
    collections::{BTreeMap, BTreeSet},
    num::NonZeroU32,
    time::Duration,
};

use axum::http::header;
use baukit_audit::{
    ActivityAction, ActivityActor, ActivityDecision, ActivityEntry, ActivityError, ActivityFilter,
    ActivityLog, FeedOwner, MemoryActivityLog, NewActivity, Outcome, Via,
};
use baukit_auth::{ApiToken, Principal};
use baukit_core::pagination::{Page, PageParams};
use baukit_data_subject::activity::{ActivityLabels, ActivityOpenApi, LabelSet, WantedLabels};
use baukit_ratelimit::{
    InMemoryRateLimitStore, Quota, RateLimitOptions, RateLimitScopeOptions, layers,
};
use baukit_test::{TraceCapture, assert_failure_logged_once, rejected_value_error};
use jiff::Timestamp;
use serde_json::json;
use utoipa::OpenApi as _;
use uuid::Uuid;

use super::support::{
    Accounts, Note, PERIOD, Principals, TestResult, activity, at, behind_access_table, get, routes,
};

const ALICE: Uuid = Uuid::from_u128(1);
const CAROL: Uuid = Uuid::from_u128(3);
const NOTE: Uuid = Uuid::from_u128(30);
const TOKEN: Uuid = Uuid::from_u128(40);
const AGENT: Uuid = Uuid::from_u128(41);
const ADMIN_TOKEN: Uuid = Uuid::from_u128(0xad);
const QUESTION: Uuid = Uuid::from_u128(50);

fn accounts() -> Accounts {
    Accounts(BTreeMap::from([("alice", ALICE), ("carol", CAROL)]))
}

#[derive(Clone)]
struct Names {
    note: &'static str,
    member: &'static str,
}

const NAMES: Names = Names {
    note: "Shopping",
    member: "Carol",
};

impl ActivityLabels for Names {
    async fn labels(&self, _: Uuid, wanted: &WantedLabels) -> Result<LabelSet, ActivityError> {
        let mut labels = LabelSet::default();
        for id in wanted.targets("note") {
            labels.name_target("note", id, self.note);
        }
        for id in wanted.members() {
            labels.name_member(*id, self.member);
        }
        for id in wanted.api_tokens() {
            labels.name_api_token(*id, "laptop", true);
        }
        Ok(labels)
    }
}

const ROW_VALUE: &str = "a private note";

/// A store that is down, so an answer other than 503 proves that no query ran.
#[derive(Clone)]
struct Down;

fn down<T>() -> Result<T, ActivityError> {
    Err(rejected_value_error(ROW_VALUE).into())
}

impl ActivityLog for Down {
    async fn record<A: ActivityAction>(
        &self,
        _: NewActivity<A>,
        _: Timestamp,
    ) -> Result<(), ActivityError> {
        down()
    }

    async fn list(
        &self,
        _: FeedOwner,
        _: &ActivityFilter,
        _: &PageParams,
    ) -> Result<Page<ActivityEntry>, ActivityError> {
        down()
    }

    async fn forget(&self, _: FeedOwner) -> Result<bool, ActivityError> {
        down()
    }

    async fn delete_expired(&self, _: Timestamp, _: NonZeroU32) -> Result<u64, ActivityError> {
        down()
    }
}

impl ActivityLabels for Down {
    async fn labels(&self, _: Uuid, _: &WantedLabels) -> Result<LabelSet, ActivityError> {
        down()
    }
}

#[tokio::test]
async fn only_the_users_own_session_may_read() -> TestResult {
    let token = ApiToken {
        id: TOKEN,
        owner_id: ALICE,
        name: "CLI".to_owned(),
        display_prefix: "bk_test".to_owned(),
        grants: ["activity:read".to_owned()].into(),
        ask_first: BTreeSet::new(),
        write_limit_per_day: None,
        spend_limit_per_day: None,
        resources: baukit_auth::access::ChosenObjects::default(),
        created_at: Timestamp::UNIX_EPOCH,
        expires_at: None,
        last_used_at: None,
        revoked_at: None,
    };
    let principals = Principals(BTreeMap::from([
        ("token", Principal::from_api_token("alice", token)),
        (
            "agent",
            Principal::new("alice").with_scopes(["activity:read"]),
        ),
    ]));
    let route = routes(
        MemoryActivityLog::default(),
        NAMES,
        accounts(),
        principals.clone(),
    );
    let mounted = behind_access_table(route.clone(), principals)?;
    for app in [route, mounted] {
        for (caller, status, code) in [
            (Some("token"), 403, Some("permission_denied")),
            (Some("agent"), 403, Some("permission_denied")),
            (Some("nobody"), 403, Some("permission_denied")),
            (None, 401, Some("unauthenticated")),
            (Some("alice"), 200, None),
        ] {
            let answer = get(&app, PERIOD, caller).await?;
            assert_eq!(answer.refused(), (status, code), "{caller:?}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_bad_query_is_refused_before_the_store() -> TestResult {
    let app = routes(Down, Down, accounts(), Principals::default());
    let actions = |count: usize| -> String {
        (0..count)
            .map(|number| format!("&action=note.a{number}"))
            .collect()
    };
    let too_many = format!("{PERIOD}{}", actions(33));
    let most = format!("{PERIOD}{}", actions(32));
    let with = |parameter: &str| format!("{PERIOD}&{parameter}");
    let window = |from: &str, to: &str| format!("/me/activity?from={from}&to={to}");
    for (path, field) in [
        (too_many, "action"),
        (with("action=Not%20a%20code"), "action"),
        (
            window("2026-12-02T00:00:00Z", "2026-12-01T00:00:00Z"),
            "from",
        ),
        (
            window("2026-01-01T00:00:00Z", "2026-12-01T00:00:00Z"),
            "from",
        ),
        (with("limit=0"), "limit"),
        (with("limit=201"), "limit"),
        (with("viaId=laptop"), "query"),
        (with("via=laptop"), "via"),
        (with("via="), "via"),
        (with(&format!("via=session&viaId={TOKEN}")), "via"),
        (window("yesterday", "2026-12-01T00:00:00Z"), "query"),
        ("/me/activity".to_owned(), "query"),
    ] {
        let answer = get(&app, &path, Some("alice")).await?;
        assert_eq!(answer.refused(), (400, Some("validation_failed")), "{path}");
        assert!(
            answer.body["error"]["details"][field].is_string(),
            "{path}: {}",
            answer.text
        );
    }

    let capture = TraceCapture::install();
    let answer = get(&app, &most, Some("alice")).await?;
    assert_eq!(answer.refused(), (503, Some("unavailable")));
    assert!(answer.headers.contains_key(header::RETRY_AFTER));
    assert!(!answer.text.contains(ROW_VALUE));
    assert_failure_logged_once(&capture, ROW_VALUE);
    Ok(())
}

#[tokio::test]
async fn a_request_over_the_limit_of_the_product_is_refused() -> TestResult {
    let principals = Principals::default();
    let route = routes(
        MemoryActivityLog::default(),
        NAMES,
        accounts(),
        principals.clone(),
    );
    let mut options = RateLimitOptions::default();
    options.ip.enabled = false;
    options.identity = RateLimitScopeOptions {
        enabled: true,
        quota: Quota::new(1, Duration::from_secs(3600), 0)?,
    };
    let limited = layers(route, InMemoryRateLimitStore::default(), options);
    let app = behind_access_table(limited, principals)?;
    assert_eq!(get(&app, PERIOD, Some("alice")).await?.status, 200);
    let over = get(&app, PERIOD, Some("alice")).await?;
    assert_eq!(over.refused(), (429, Some("rate_limited")));
    assert_eq!(get(&app, PERIOD, Some("carol")).await?.status, 200);
    Ok(())
}

#[tokio::test]
async fn an_entry_names_only_what_the_caller_may_know() -> TestResult {
    let log = MemoryActivityLog::default();
    let own = activity(ALICE, Note::Deleted, Via::ApiToken(TOKEN), Some(NOTE));
    let by = |actor| NewActivity {
        actor,
        via: Via::ApiToken(ADMIN_TOKEN),
        target: None,
        ..own
    };
    let batch = NewActivity {
        via: Via::OauthClient(AGENT),
        target: None,
        count: NonZeroU32::new(3).ok_or("count")?,
        outcome: Outcome::Denied,
        ..own
    };
    log.record(own, at(5)?).await?;
    log.record(batch, at(4)?).await?;
    log.record(by(ActivityActor::Support), at(3)?).await?;
    log.record(by(ActivityActor::System), at(2)?).await?;
    log.record(by(ActivityActor::Member(CAROL)), at(1)?).await?;
    let second = Names {
        note: "Never shown",
        member: "Never shown",
    };
    let app = routes(
        log.clone(),
        (NAMES, second),
        accounts(),
        Principals::default(),
    );

    let answer = get(&app, PERIOD, Some("alice")).await?;
    assert_eq!(answer.headers[header::CACHE_CONTROL], "no-store");
    let mut body = answer.body;
    for item in body["items"].as_array_mut().ok_or("items")? {
        let fields = item.as_object_mut().ok_or("item")?;
        assert!(fields.remove("id").is_some_and(|id| id.is_string()));
        assert_eq!(fields.remove("action"), Some(json!("note.deleted")));
    }
    let entry = |hour: u32, actor| {
        json!({
            "occurredAt": format!("2026-12-20T0{hour}:00:00Z"),
            "outcome": "succeeded",
            "actor": actor,
            "target": {"kind": "note"},
            "count": 1,
        })
    };
    let expected = json!({
        "items": [
            {
                "occurredAt": "2026-12-20T05:00:00Z",
                "outcome": "succeeded",
                "actor": {"kind": "self"},
                "via": {"kind": "api_token", "id": TOKEN, "label": "laptop", "active": true},
                "target": {"kind": "note", "id": NOTE, "label": "Shopping"},
                "count": 1,
            },
            {
                "occurredAt": "2026-12-20T04:00:00Z",
                "outcome": "denied",
                "actor": {"kind": "self"},
                "via": {"kind": "oauth_client", "id": AGENT},
                "target": {"kind": "note"},
                "count": 3,
            },
            entry(3, json!({"kind": "support"})),
            entry(2, json!({"kind": "system"})),
            entry(1, json!({"kind": "member", "label": "Carol"})),
        ],
        "nextCursor": null,
    });
    assert_eq!(body, expected);

    log.forget(FeedOwner::Account(CAROL)).await?;
    let answer = get(&app, PERIOD, Some("alice")).await?;
    assert_eq!(
        answer.body["items"][4]["actor"],
        json!({"kind": "former_member"})
    );
    Ok(())
}

#[tokio::test]
async fn an_entry_says_what_the_caller_answered_to_an_agent_that_asked() -> TestResult {
    let log = MemoryActivityLog::default();
    let approved = NewActivity {
        decision: Some(ActivityDecision::Approved(QUESTION)),
        ..activity(ALICE, Note::Deleted, Via::OauthClient(AGENT), Some(NOTE))
    };
    let rejected = NewActivity {
        decision: Some(ActivityDecision::Rejected(QUESTION)),
        outcome: Outcome::Denied,
        target: None,
        ..approved
    };
    let by_member = NewActivity {
        actor: ActivityActor::Member(CAROL),
        ..approved
    };
    let unasked = NewActivity {
        decision: None,
        ..approved
    };
    for (entry, hour) in [(approved, 4), (rejected, 3), (by_member, 2), (unasked, 1)] {
        log.record(entry, at(hour)?).await?;
    }
    let app = routes(log, (NAMES, NAMES), accounts(), Principals::default());

    let answer = get(&app, PERIOD, Some("alice")).await?;
    let shown: Vec<_> = answer.body["items"]
        .as_array()
        .ok_or("items")?
        .iter()
        .map(|item| (&item["outcome"], &item["via"]["kind"], &item["decision"]))
        .collect();
    let decision = |answer: &str| json!({"answer": answer, "pendingActionId": QUESTION});
    let (client, missing) = (json!("oauth_client"), json!(null));
    let (succeeded, denied) = (json!("succeeded"), json!("denied"));
    assert_eq!(
        shown,
        [
            (&succeeded, &client, &decision("approved")),
            (&denied, &client, &decision("rejected")),
            (&succeeded, &missing, &missing),
            (&succeeded, &client, &missing),
        ]
    );
    Ok(())
}

#[test]
fn openapi_documents_the_route() -> TestResult {
    let document = serde_json::to_value(ActivityOpenApi::openapi())?;
    let operation = &document["paths"]["/me/activity"]["get"];
    let parameters: Vec<_> = operation["parameters"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|parameter| {
            (
                parameter["name"].as_str().unwrap_or_default(),
                parameter["in"].as_str().unwrap_or_default(),
                parameter["required"] == json!(true),
            )
        })
        .collect();
    assert_eq!(
        parameters,
        [
            ("from", "query", true),
            ("to", "query", true),
            ("action", "query", false),
            ("via", "query", false),
            ("viaId", "query", false),
            ("targetId", "query", false),
            ("limit", "query", false),
            ("cursor", "query", false),
        ]
    );
    let schema_of = |name: &str| {
        let mut parameters = operation["parameters"].as_array().into_iter().flatten();
        parameters
            .find(|parameter| parameter["name"] == name)
            .map(|parameter| &parameter["schema"])
    };
    let via = schema_of("via").ok_or("via")?;
    assert!(via.to_string().contains(r#""enum":["session"]"#));
    assert_eq!(
        schema_of("action"),
        Some(&json!({
            "description": "Only these action codes. Repeat the parameter for more than one.",
            "type": "array",
            "maxItems": 32,
            "items": {"type": "string", "maxLength": 64, "pattern": "^[a-z0-9._:-]+$"},
        }))
    );
    assert_eq!(operation["operationId"], "list_activity");
    let schemas = &document["components"]["schemas"];
    assert_eq!(
        schemas["ActivityPageDto"]["required"],
        json!(["items", "nextCursor"])
    );
    assert_eq!(
        schemas["ActivityEntryDto"]["required"],
        json!(["id", "occurredAt", "action", "outcome", "actor", "count"])
    );
    assert_eq!(
        schemas["ActivityActorKindDto"]["enum"],
        json!(["self", "member", "former_member", "support", "system"])
    );
    assert_eq!(
        schemas["ActivityAnswerDto"]["enum"],
        json!(["approved", "rejected"])
    );
    Ok(())
}
