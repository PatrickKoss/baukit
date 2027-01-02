//! What a caller learns about a link that belongs to somebody else.

use super::*;

fn owner_routes(today: jiff::civil::Date) -> [(&'static str, &'static str, String); 7] {
    [
        ("GET", "", String::new()),
        ("PATCH", "", r#"{"shareXp":true}"#.to_owned()),
        ("DELETE", "", String::new()),
        ("POST", "/reenable", String::new()),
        ("POST", "/test", String::new()),
        ("POST", "/replay", format!(r#"{{"since":"{today}"}}"#)),
        ("GET", "/deliveries", String::new()),
    ]
}

const REQUEST_ID_HEADER: &str = "x-request-id";

/// A response without its request ID, which differs on every call.
#[derive(Debug, PartialEq)]
struct Answer {
    status: StatusCode,
    headers: axum::http::HeaderMap,
    body: String,
}

async fn answer(app: &Router, request: Request<Body>) -> Result<Answer, Box<dyn Error>> {
    let response = app.clone().oneshot(request).await?;
    let (parts, body) = response.into_parts();
    let mut headers = parts.headers;
    let request_id = headers.remove(REQUEST_ID_HEADER);
    let body = axum::body::to_bytes(body, SUITE_MAX_BODY_BYTES).await?;
    let mut body = String::from_utf8(body.to_vec())?;
    if let Some(request_id) = request_id {
        body = body.replace(request_id.to_str()?, "");
    }
    Ok(Answer {
        status: parts.status,
        headers,
        body,
    })
}

fn owner_request(
    user: Uuid,
    (method, action, body): (&str, &str, &str),
    link: Uuid,
) -> Result<Request<Body>, Box<dyn Error>> {
    Ok(Request::builder()
        .method(method)
        .uri(format!("/api/v1/suite/links/{link}{action}"))
        .header("authorization", format!("Bearer {user}"))
        .header("content-type", "application/json")
        .body(Body::from(body.to_owned()))?)
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_link_of_another_user_answers_like_an_unknown_one() -> TestResult {
    let (db, context, owner) = authorizer_fixture().await?;
    let stranger = user(&db.pool, "suite-stranger").await?;
    let service = SuiteLinkService::new(Arc::clone(&context));
    let (link, _) = exchange_link(&service, owner, None, None).await?;
    let app = common::app_with_suite(
        &db.pool,
        module(&db.pool, context, Arc::new(Applier::default())),
    );
    let today = Timestamp::now()
        .to_zoned_datetime(jiff::tz::TimeZone::UTC)
        .date();

    for (method, action, body) in owner_routes(today) {
        let route = (method, action, body.as_str());
        let foreign = answer(&app, owner_request(stranger, route, link.id)?).await?;
        let unknown = answer(&app, owner_request(stranger, route, Uuid::now_v7())?).await?;
        assert_eq!(foreign.status, StatusCode::NOT_FOUND, "{route:?}");
        assert_eq!(foreign, unknown, "{route:?}");
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn unsigned_calls_do_not_tell_a_link_from_an_unknown_id() -> TestResult {
    let (db, mut context, owner) = authorizer_fixture().await?;
    // Hold the window fixed so database latency cannot replenish the test budget.
    Arc::get_mut(&mut context).ok_or("shared context")?.limiter =
        TestLimiter::Fixed(Arc::default());
    let service = SuiteLinkService::new(Arc::clone(&context));
    let (link, _) = exchange_link(&service, owner, None, None).await?;
    let key = secret(&db.pool, &link).await;
    let app = common::app_with_suite(
        &db.pool,
        module(&db.pool, context, Arc::new(Applier::default())),
    );
    let now = Timestamp::now();
    let mut event = activity(24, Some(24)).envelope("remote", "beta");
    event.event_type = "beta.activity.completed".into();
    event.occurred_at = now;

    for attempt in 0..SUITE_INBOUND_UNKNOWN_LIMIT {
        let id = if attempt % 2 == 0 {
            link.id
        } else {
            Uuid::now_v7()
        };
        let forged = answer(
            &app,
            signed_inbound_request(now, id, &event, b"not the secret of the link")?,
        )
        .await?;
        assert_eq!(forged.status, StatusCode::UNAUTHORIZED, "attempt {attempt}");
    }
    let forged = |id| signed_inbound_request(now, id, &event, b"not the secret of the link");
    let known = answer(&app, forged(link.id)?).await?;
    let unknown = answer(&app, forged(Uuid::now_v7())?).await?;
    assert_eq!(known.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(known, unknown);

    for _ in 0..SUITE_INBOUND_LINK_LIMIT {
        let signed = answer(&app, signed_inbound_request(now, link.id, &event, &key)?).await?;
        assert!(signed.status.is_success(), "forged calls used up the limit");
    }
    Ok(())
}
