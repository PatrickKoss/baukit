//! A page with a one-time code through the routes: hold, exchange, refresh and logout.

use super::{refresh::CapturedLogs, *};

const ROUTE: &str = "/invite/one-time-4711?tab=x";
const CODE: &str = "one-time-4711";
const KEY: &str = "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789-_AbCdE";
const OTHER_KEY: &str = "zbCdEfGhIjKlMnOpQrStUvWxYz0123456789-_AbCdE";
const CLEARED: &str = "acme-session-return=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0";

fn hold_body(route: &str) -> Value {
    serde_json::json!({ "returnKey": KEY, "route": route })
}

fn keyed_exchange(key: impl Into<Value>) -> Value {
    let mut body = exchange_body();
    body["returnKey"] = key.into();
    body
}

fn raw_hold(body: impl Into<Body>) -> Result<Request<Body>, TestError> {
    Ok(Request::post("/auth/session/return")
        .header(ORIGIN, WEB_ORIGIN)
        .header(BROWSER_SESSION_HEADER, "1")
        .header(CONTENT_TYPE, "application/json")
        .body(body.into())?)
}

/// The `Set-Cookie` headers for the return cookie.
fn return_cookies(response: &Response) -> Vec<String> {
    response
        .headers()
        .get_all(SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .filter(|value| value.contains("-return="))
        .map(str::to_owned)
        .collect()
}

fn assert_not_stored(response: &Response) {
    assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
}

async fn held(harness: &Harness) -> Result<String, TestError> {
    let response = send(
        &harness.app,
        request("return", None, Some(&hold_body(ROUTE)))?,
    )
    .await?;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let cookies = return_cookies(&response);
    cookie_pair(cookies.first().ok_or("no return cookie")?)
}

/// Sends an exchange that must succeed and returns its body and return cookies.
async fn exchanged(
    harness: &Harness,
    cookie: &str,
    body: &Value,
) -> Result<(Value, Vec<String>), TestError> {
    let response = send(&harness.app, request("exchange", Some(cookie), Some(body))?).await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_not_stored(&response);
    assert!(set_cookie(&response).is_some_and(|cookie| cookie.starts_with("acme-session=")));
    let cookies = return_cookies(&response);
    Ok((json(response).await?, cookies))
}

async fn assert_untouched(harness: &Harness, cookie: &str, body: &Value) -> TestResult {
    let (answer, cookies) = exchanged(harness, cookie, body).await?;
    assert!(answer.get("returnRoute").is_none(), "{answer}");
    assert_eq!(cookies, Vec::<String>::new());
    Ok(())
}

#[tokio::test]
async fn a_hold_sets_an_encrypted_cookie_without_a_session_or_the_store() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    harness.store.away.store(true, Ordering::SeqCst);
    let response = send(
        &harness.app,
        request("return", None, Some(&hold_body(ROUTE)))?,
    )
    .await?;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_not_stored(&response);
    assert!(!response.headers().contains_key("location"));
    let cookies = return_cookies(&response);
    let [cookie] = cookies.as_slice() else {
        return Err(format!("{} return cookies", cookies.len()).into());
    };
    assert!(cookie.starts_with("acme-session-return="));
    assert!(cookie.ends_with("; Path=/; HttpOnly; SameSite=Strict; Max-Age=1800"));
    let value = cookie_pair(cookie)?;
    let value = value.split_once('=').ok_or("no value")?.1;
    let packed = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(value)?;
    assert_eq!(packed.first(), Some(&1));
    let shown = String::from_utf8_lossy(&packed).into_owned();
    assert!(!cookie.contains(CODE) && !shown.contains(CODE));
    assert!(to_bytes(response.into_body(), usize::MAX).await?.is_empty());
    assert!(harness.store.rows.lock().await.is_empty());
    assert_eq!(harness.limiter.limits(), [AUTH_SESSION_IP_LIMIT]);
    Ok(())
}

#[tokio::test]
async fn the_production_return_cookie_has_the_host_prefix_and_secure() -> TestResult {
    let harness = harness_with(
        production_config()?,
        &["https://app.example.com"],
        FakeIdp::default(),
        RecordingLimiter::default(),
    )
    .await?;
    let mut hold = request("return", None, Some(&hold_body(ROUTE)))?;
    hold.headers_mut()
        .insert(ORIGIN, "https://app.example.com".parse()?);
    let response = send(&harness.app, hold).await?;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let cookie = return_cookies(&response).pop().ok_or("no return cookie")?;
    assert!(cookie.starts_with("__Host-acme-session-return="));
    assert!(cookie.ends_with("; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age=1800"));
    assert!(!cookie.to_ascii_lowercase().contains("domain"));
    Ok(())
}

#[tokio::test]
async fn a_hold_refuses_each_malformed_request() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let long = format!("/{}", "x".repeat(1024));
    let keyed = |key: Value| serde_json::json!({ "returnKey": key, "route": ROUTE }).to_string();
    let cases = [
        ("empty body", String::new()),
        ("not JSON", "returnKey".to_owned()),
        ("no key", serde_json::json!({ "route": ROUTE }).to_string()),
        (
            "no route",
            serde_json::json!({ "returnKey": KEY }).to_string(),
        ),
        ("numeric key", keyed(43.into())),
        ("short key", keyed(KEY[1..].into())),
        ("long key", keyed(format!("{KEY}A").into())),
        ("padded key", keyed(format!("{}=", &KEY[1..]).into())),
        ("standard base64 key", keyed(KEY.replace('-', "+").into())),
        ("empty route", hold_body("").to_string()),
        ("long route", hold_body(&long).to_string()),
        ("relative route", hold_body("invite/abc").to_string()),
        (
            "absolute URL",
            hold_body("https://evil.example/").to_string(),
        ),
        ("other host", hold_body("//evil.example/").to_string()),
        (
            "other host by backslash",
            hold_body("/\\evil.example/").to_string(),
        ),
        (
            "other host by tab",
            hold_body("/\t/evil.example/").to_string(),
        ),
        ("fragment", hold_body("/invite/abc#x").to_string()),
    ];
    for (name, body) in cases {
        let response = send(&harness.app, raw_hold(body)?).await?;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{name}");
        assert_not_stored(&response);
        assert!(set_cookie(&response).is_none(), "{name}");
        let answer = json(response).await?;
        assert_eq!(answer["error"]["code"], "bad_request", "{name}");
        assert!(!answer.to_string().contains("evil"), "{name}: {answer}");
        assert!(!answer.to_string().contains(CODE), "{name}: {answer}");
    }
    let longest = send(
        &harness.app,
        raw_hold(hold_body(&long[..1024]).to_string())?,
    )
    .await?;
    assert_eq!(longest.status(), StatusCode::NO_CONTENT);
    Ok(())
}

#[tokio::test]
async fn a_hold_takes_a_body_of_two_kibibytes_and_no_more() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let padded = |length: usize| format!("{:<length$}", hold_body(ROUTE).to_string());
    let largest = send(&harness.app, raw_hold(padded(2048))?).await?;
    assert_eq!(largest.status(), StatusCode::NO_CONTENT);

    let refused = send(&harness.app, raw_hold(padded(2049))?).await?;
    assert_eq!(refused.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_not_stored(&refused);
    assert!(set_cookie(&refused).is_none());
    assert_eq!(json(refused).await?["error"]["code"], "payload_too_large");
    Ok(())
}

#[tokio::test]
async fn a_hold_runs_into_the_ip_rate_limit() -> TestResult {
    let harness = harness_with(
        local_config()?.with_insecure_local_cookie(true),
        &[WEB_ORIGIN],
        FakeIdp::default(),
        RecordingLimiter {
            limited_group: Some(AUTH_SESSION_IP_LIMIT.group),
            ..RecordingLimiter::default()
        },
    )
    .await?;
    let response = send(
        &harness.app,
        request("return", None, Some(&hold_body(ROUTE)))?,
    )
    .await?;
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_not_stored(&response);
    assert_eq!(response.headers()[RETRY_AFTER], "7");
    assert!(set_cookie(&response).is_none());
    Ok(())
}

#[tokio::test]
async fn an_exchange_returns_the_held_page_and_clears_its_cookie() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let cookie = held(&harness).await?;
    let (answer, cookies) = exchanged(&harness, &cookie, &keyed_exchange(KEY)).await?;
    assert_eq!(answer["returnRoute"], ROUTE);
    assert_eq!(answer["accessToken"], "access-0");
    assert_eq!(cookies, [CLEARED]);
    Ok(())
}

#[tokio::test]
async fn a_second_hold_replaces_the_page_and_the_key_of_the_first() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    held(&harness).await?;
    let second = serde_json::json!({ "returnKey": OTHER_KEY, "route": "/invite/second" });
    let response = send(&harness.app, request("return", None, Some(&second))?).await?;
    let cookie = cookie_pair(&return_cookies(&response).pop().ok_or("no return cookie")?)?;
    assert_untouched(&harness, &cookie, &keyed_exchange(KEY)).await?;
    let (answer, _) = exchanged(&harness, &cookie, &keyed_exchange(OTHER_KEY)).await?;
    assert_eq!(answer["returnRoute"], "/invite/second");
    Ok(())
}

#[tokio::test]
async fn an_exchange_without_a_usable_key_answers_as_before() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let cookie = held(&harness).await?;
    let (answer, cookies) = exchanged(&harness, &cookie, &exchange_body()).await?;
    let fields = answer.as_object().ok_or("no object")?.keys();
    assert_eq!(
        fields.collect::<Vec<_>>(),
        ["accessToken", "expiresAt", "expiresIn", "subject"]
    );
    assert_eq!(cookies, Vec::<String>::new());

    for malformed in [
        Value::Null,
        43.into(),
        "".into(),
        KEY[1..].into(),
        serde_json::json!({ "key": KEY }),
    ] {
        assert_untouched(&harness, &cookie, &keyed_exchange(malformed)).await?;
    }
    let out_of_range = exchange_body()
        .to_string()
        .replacen('{', r#"{"returnKey":1e999,"#, 1);
    let mut exchange = raw_hold(out_of_range)?;
    *exchange.uri_mut() = "/auth/session/exchange".parse()?;
    let response = send(&harness.app, exchange).await?;
    assert_eq!(response.status(), StatusCode::OK);
    Ok(())
}

#[tokio::test]
async fn a_cookie_that_the_key_does_not_open_stays_for_its_own_tab() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let cookie = held(&harness).await?;
    assert_untouched(&harness, &cookie, &keyed_exchange(OTHER_KEY)).await?;

    let (start, last) = cookie.split_at(cookie.len() - 1);
    let changed = format!("{start}{}", if last == "A" { "Q" } else { "A" });
    assert_untouched(&harness, &changed, &keyed_exchange(KEY)).await?;

    let unknown_version = cookie.replacen("-return=A", "-return=B", 1);
    assert_ne!(unknown_version, cookie);
    assert_untouched(&harness, &unknown_version, &keyed_exchange(KEY)).await?;

    assert_untouched(&harness, "other=1", &keyed_exchange(KEY)).await?;

    let (answer, _) = exchanged(&harness, &cookie, &keyed_exchange(KEY)).await?;
    assert_eq!(answer["returnRoute"], ROUTE);
    Ok(())
}

#[tokio::test]
async fn a_held_page_expires_after_thirty_minutes() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let cookie = held(&harness).await?;
    harness
        .clock
        .advance(SignedDuration::from_mins(30) - SignedDuration::from_millis(1));
    let (answer, _) = exchanged(&harness, &cookie, &keyed_exchange(KEY)).await?;
    assert_eq!(answer["returnRoute"], ROUTE);

    harness.clock.advance(SignedDuration::from_millis(1));
    let (answer, cookies) = exchanged(&harness, &cookie, &keyed_exchange(KEY)).await?;
    assert!(answer.get("returnRoute").is_none());
    assert_eq!(cookies, [CLEARED]);
    Ok(())
}

#[tokio::test]
async fn a_failed_exchange_keeps_the_page_for_the_next_try() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let cookie = held(&harness).await?;
    let mut rejected = keyed_exchange(KEY);
    rejected["code"] = "bad-code".into();
    for (away, status) in [
        (false, StatusCode::BAD_REQUEST),
        (true, StatusCode::SERVICE_UNAVAILABLE),
    ] {
        harness.store.away.store(away, Ordering::SeqCst);
        let body = if away {
            keyed_exchange(KEY)
        } else {
            rejected.clone()
        };
        let response = send(
            &harness.app,
            request("exchange", Some(&cookie), Some(&body))?,
        )
        .await?;
        assert_eq!(response.status(), status);
        assert!(set_cookie(&response).is_none());
        assert!(!json(response).await?.to_string().contains(CODE));
    }
    harness.store.away.store(false, Ordering::SeqCst);

    let (answer, _) = exchanged(&harness, &cookie, &keyed_exchange(KEY)).await?;
    assert_eq!(answer["returnRoute"], ROUTE);
    Ok(())
}

#[tokio::test]
async fn a_successful_logout_clears_the_page_and_a_refresh_does_not() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let page = held(&harness).await?;
    let session = signed_in(&harness).await?;
    let both = format!("{session}; {page}");
    let refresh = send(&harness.app, request("refresh", Some(&both), None)?).await?;
    assert_eq!(refresh.status(), StatusCode::OK);
    assert_eq!(return_cookies(&refresh), Vec::<String>::new());
    let session = cookie_pair(&set_cookie(&refresh).ok_or("no rotated cookie")?)?;
    let both = format!("{session}; {page}");

    harness.store.away.store(true, Ordering::SeqCst);
    let failed = send(&harness.app, request("logout", Some(&both), None)?).await?;
    assert_eq!(failed.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(set_cookie(&failed).is_none());
    harness.store.away.store(false, Ordering::SeqCst);

    for (cookies, status) in [
        (both.as_str(), StatusCode::OK),
        (page.as_str(), StatusCode::NO_CONTENT),
    ] {
        let response = send(&harness.app, request("logout", Some(cookies), None)?).await?;
        assert_eq!(response.status(), status);
        assert_eq!(return_cookies(&response), [CLEARED]);
        assert!(set_cookie(&response).is_some_and(|cookie| cookie.starts_with("acme-session=;")));
    }
    Ok(())
}

#[tokio::test]
async fn neither_logs_nor_debug_output_show_the_page_or_its_key() -> TestResult {
    let state = BrowserSessionState::from_parts(
        local_config()?.with_insecure_local_cookie(true),
        &http_options(&[WEB_ORIGIN])?,
        Arc::new(MemoryStore::new().await?),
        Arc::new(FakeIdp {
            exchange_id_token: Some(UNPUBLISHED_KEY.to_owned()),
            ..FakeIdp::default()
        }),
        Arc::new(FakeClock::new()),
        Arc::new(RecordingLimiter::default()),
    )?;
    let debug = format!("{state:?}");
    let broken: Router = router(state);
    let harness = harness(FakeIdp::default()).await?;
    let logs = CapturedLogs::default();
    let writer = logs.clone();
    let guard = baukit_test::capture_default(
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish(),
    );

    let cookie = held(&harness).await?;
    let fragment = format!("{ROUTE}#x");
    let refused = send(&harness.app, raw_hold(hold_body(&fragment).to_string())?).await?;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    let keyed = keyed_exchange(KEY);
    let failed = send(&broken, request("exchange", Some(&cookie), Some(&keyed))?).await?;
    assert_eq!(failed.status(), StatusCode::BAD_GATEWAY);
    let (answer, _) = exchanged(&harness, &cookie, &keyed).await?;
    assert_eq!(answer["returnRoute"], ROUTE);

    drop(guard);
    let logs = logs.text()?;
    assert!(logs.contains("IdP response failed verification"), "{logs}");
    let sealed = cookie.split_once('=').ok_or("no value")?.1;
    for secret in [CODE, KEY, sealed] {
        assert!(!logs.contains(secret), "{logs}");
        assert!(!debug.contains(secret), "{debug}");
    }
    Ok(())
}
