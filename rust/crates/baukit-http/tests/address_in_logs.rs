//! An address can hold a code in its path and in its query, and neither reaches a log line or a span.

use std::{
    io::{self, Write},
    sync::{Arc, Mutex},
};

use axum::{
    Router,
    body::Body,
    http::{Method, Request, StatusCode},
    routing::get,
};
use baukit_http::{ApiError, HttpOptions, finalize};
use tower::ServiceExt as _;
use tracing::level_filters::LevelFilter;
use tracing_subscriber::fmt::format::FmtSpan;

const PATH_CODE: &str = "PathCode7";
const QUERY_CODE: &str = "QueryCode8";

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Write for Log {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .map_err(|_| io::Error::other("poisoned"))?
            .write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn no_log_line_holds_the_code_of_an_address() -> Result<(), Box<dyn std::error::Error>> {
    let log = Log::default();
    let writer = log.clone();
    let _guard = baukit_test::capture_default(
        tracing_subscriber::fmt()
            .with_max_level(LevelFilter::TRACE)
            .with_span_events(FmtSpan::FULL)
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish(),
    );
    let app = finalize(
        Router::new()
            .route("/invite/{token}", get(|| async { "ok" }))
            .route(
                "/failing/{token}",
                get(|| async { Err::<(), _>(ApiError::internal(io::Error::other("no database"))) }),
            ),
        HttpOptions::default(),
    );

    for (method, page, status) in [
        (Method::GET, "invite", StatusCode::OK),
        (Method::POST, "invite", StatusCode::METHOD_NOT_ALLOWED),
        (Method::GET, "failing", StatusCode::INTERNAL_SERVER_ERROR),
        (Method::GET, "no-such-route", StatusCode::NOT_FOUND),
    ] {
        let request = Request::builder()
            .method(method)
            .uri(format!("/{page}/{PATH_CODE}?token={QUERY_CODE}"))
            .body(Body::empty())?;
        assert_eq!(app.clone().oneshot(request).await?.status(), status);
    }

    let bytes = log.0.lock().map_err(|_| "poisoned")?.clone();
    let text = String::from_utf8(bytes)?;
    for route in ["/invite/{token}", "/failing/{token}", "unmatched"] {
        assert!(text.contains(route), "{route} is missing in {text}");
    }
    assert!(!text.contains(PATH_CODE), "{text}");
    assert!(!text.contains(QUERY_CODE), "{text}");
    Ok(())
}
