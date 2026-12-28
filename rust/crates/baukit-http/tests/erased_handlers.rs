//! An erased handler answers like the handler behind it.

use std::{future::pending, sync::Arc, time::Duration};

use axum::{
    Json, Router,
    body::{Body, Bytes, to_bytes},
    extract::{Path, State},
    http::{HeaderMap, Method, Request, StatusCode, header},
    routing::{get, post},
};
use baukit_http::{ApiError, HttpOptions, X_REQUEST_ID, erased, finalize};
use tokio::sync::Notify;
use tower::ServiceExt as _;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const OFFSET: u32 = 40;

async fn add(
    State(offset): State<u32>,
    Path(number): Path<u32>,
) -> ([(&'static str, &'static str); 1], String) {
    ([("x-handler", "add")], (offset + number).to_string())
}

async fn echo(Json(numbers): Json<Vec<u32>>) -> (StatusCode, Json<Vec<u32>>) {
    (StatusCode::CREATED, Json(numbers))
}

async fn refuse() -> Result<(), ApiError> {
    Err(ApiError::not_found("no such note"))
}

fn plain() -> Router {
    let routes = Router::new()
        .route("/add/{number}", get(add))
        .route("/echo", post(echo))
        .route("/refuse", get(refuse))
        .with_state(OFFSET);
    finalize(routes, HttpOptions::default())
}

fn hidden() -> Router {
    let routes = Router::new()
        .route("/add/{number}", get(erased(add)))
        .route("/echo", post(erased(echo)))
        .route("/refuse", get(erased(refuse)))
        .with_state(OFFSET);
    finalize(routes, HttpOptions::default())
}

async fn answer(
    router: Router,
    method: Method,
    path: &str,
    body: &'static str,
) -> Result<(StatusCode, HeaderMap, Bytes), Box<dyn std::error::Error>> {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .header(X_REQUEST_ID, "one-request")
        .body(Body::from(body))?;
    let (parts, body) = router.oneshot(request).await?.into_parts();
    Ok((
        parts.status,
        parts.headers,
        to_bytes(body, usize::MAX).await?,
    ))
}

#[tokio::test]
async fn an_erased_handler_answers_like_the_plain_one() -> TestResult {
    let cases = [
        (Method::GET, "/add/2", "", StatusCode::OK),
        (Method::HEAD, "/add/2", "", StatusCode::OK),
        (Method::GET, "/add/two", "", StatusCode::BAD_REQUEST),
        (Method::PUT, "/add/2", "", StatusCode::METHOD_NOT_ALLOWED),
        (Method::POST, "/echo", "[1,2]", StatusCode::CREATED),
        (Method::POST, "/echo", "[1,", StatusCode::BAD_REQUEST),
        (
            Method::POST,
            "/echo",
            "{}",
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (Method::GET, "/refuse", "", StatusCode::NOT_FOUND),
    ];
    for (method, path, body, status) in cases {
        let expected = answer(plain(), method.clone(), path, body).await?;
        let actual = answer(hidden(), method.clone(), path, body).await?;
        assert_eq!(expected.0, status, "{method} {path}");
        assert_eq!(actual, expected, "{method} {path}");
    }
    Ok(())
}

#[tokio::test]
async fn an_erased_handler_gets_the_state_and_the_path_parameter() -> TestResult {
    let (_, headers, body) = answer(hidden(), Method::GET, "/add/2", "").await?;

    assert_eq!(&body[..], b"42");
    assert_eq!(
        headers.get("x-handler").map(|value| value.as_bytes()),
        Some(&b"add"[..])
    );
    Ok(())
}

struct NotifyOnDrop(Arc<Notify>);

impl Drop for NotifyOnDrop {
    fn drop(&mut self) {
        self.0.notify_one();
    }
}

#[derive(Clone, Default)]
struct Wait {
    started: Arc<Notify>,
    dropped: Arc<Notify>,
}

async fn wait_forever(State(wait): State<Wait>) {
    let _guard = NotifyOnDrop(Arc::clone(&wait.dropped));
    wait.started.notify_one();
    pending::<()>().await;
}

#[tokio::test(start_paused = true)]
async fn a_dropped_request_drops_the_future_of_its_handler() -> TestResult {
    let wait = Wait::default();
    let router = Router::new()
        .route("/", get(erased(wait_forever)))
        .with_state(wait.clone());
    let mut response = Box::pin(router.oneshot(Request::new(Body::empty())));

    tokio::select! {
        _ = &mut response => return Err("the handler answered".into()),
        () = wait.started.notified() => {}
    }
    let while_running = tokio::time::timeout(Duration::from_secs(1), wait.dropped.notified()).await;
    assert!(
        while_running.is_err(),
        "the handler's future ended before the request"
    );
    drop(response);

    tokio::time::timeout(Duration::from_secs(1), wait.dropped.notified()).await?;
    Ok(())
}
