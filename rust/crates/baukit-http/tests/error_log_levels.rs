//! One failed request writes one ERROR line: inner spans record their error at WARN and the
//! HTTP boundary logs the 500 with its cause chain. Runs as its own test binary so its
//! subscriber sees every callsite.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode},
    response::IntoResponse as _,
    routing::get,
};
use baukit_http::{ApiError, HttpOptions, finalize};
use tower::ServiceExt as _;
use tracing::{Event, Level, Subscriber, field::Field, field::Visit};
use tracing_subscriber::{Layer, layer::Context, prelude::*};

#[derive(Debug, thiserror::Error)]
#[error("connection refused")]
struct AdapterError;

#[derive(Debug, thiserror::Error)]
#[error("loading the item failed")]
struct ServiceError(#[source] AdapterError);

#[tracing::instrument(skip_all, err(level = "warn"))]
async fn load_item() -> Result<String, AdapterError> {
    Err(AdapterError)
}

#[tracing::instrument(skip_all, err(level = "warn"))]
async fn get_item() -> Result<String, ServiceError> {
    load_item().await.map_err(ServiceError)
}

#[tracing::instrument(skip_all, err(level = "warn"))]
async fn item_handler() -> Result<String, ApiError> {
    get_item().await.map_err(ApiError::internal)
}

#[derive(Clone, Debug)]
struct CapturedEvent {
    level: Level,
    fields: String,
}

#[derive(Clone, Default)]
struct EventLog(Arc<Mutex<Vec<CapturedEvent>>>);

impl EventLog {
    fn at(&self, level: Level) -> Vec<CapturedEvent> {
        self.0
            .lock()
            .map(|events| {
                events
                    .iter()
                    .filter(|event| event.level == level)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }
}

struct FieldText(String);

impl Visit for FieldText {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.0.push_str(&format!("{}={value:?} ", field.name()));
    }
}

impl<S: Subscriber> Layer<S> for EventLog {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        let mut fields = FieldText(String::new());
        event.record(&mut fields);
        if let Ok(mut events) = self.0.lock() {
            events.push(CapturedEvent {
                level: *event.metadata().level(),
                fields: fields.0,
            });
        }
    }
}

#[tokio::test]
async fn a_failed_request_logs_one_error_and_warns_in_inner_spans()
-> Result<(), Box<dyn std::error::Error>> {
    let log = EventLog::default();
    let _guard = baukit_test::capture_default(tracing_subscriber::registry().with(log.clone()));
    let app = finalize(
        Router::new().route("/items", get(item_handler)),
        HttpOptions::default(),
    );

    let response = app
        .oneshot(Request::builder().uri("/items").body(Body::empty())?)
        .await?;

    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let errors = log.at(Level::ERROR);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(
        errors[0]
            .fields
            .contains("loading the item failed: connection refused"),
        "{errors:?}"
    );
    let warnings = log.at(Level::WARN);
    let messages: Vec<&str> = warnings.iter().map(|event| event.fields.as_str()).collect();
    assert_eq!(warnings.len(), 3, "{messages:?}");
    assert!(
        messages
            .iter()
            .any(|m| m.contains("error=connection refused")),
        "{messages:?}"
    );
    assert!(
        messages
            .iter()
            .any(|m| m.contains("error=loading the item failed")),
        "{messages:?}"
    );
    assert!(
        messages
            .iter()
            .any(|m| m.contains("error=An internal error occurred")),
        "{messages:?}"
    );
    Ok(())
}

async fn answer(app: Router) -> Result<(StatusCode, String), Box<dyn std::error::Error>> {
    let response = finalize(app, HttpOptions::default())
        .oneshot(Request::builder().uri("/items").body(Body::empty())?)
        .await?;
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX).await?;
    Ok((status, String::from_utf8(body.to_vec())?))
}

#[tokio::test]
async fn an_unavailable_answer_with_a_cause_logs_one_error_and_hides_it_from_the_client()
-> Result<(), Box<dyn std::error::Error>> {
    let log = EventLog::default();
    let _guard = baukit_test::capture_default(tracing_subscriber::registry().with(log.clone()));
    let app = Router::new().route(
        "/items",
        get(|| async {
            ApiError::unavailable(Duration::from_secs(5)).with_cause(ServiceError(AdapterError))
        }),
    );

    let (status, body) = answer(app).await?;

    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(!body.contains("connection refused"), "{body}");
    assert!(log.at(Level::WARN).is_empty());
    let errors = log.at(Level::ERROR);
    assert_eq!(errors.len(), 1, "{errors:?}");
    for expected in [
        "error=loading the item failed: connection refused",
        "code=\"unavailable\"",
        "error_log_levels.rs:",
        "retry_after_s=5",
    ] {
        assert!(errors[0].fields.contains(expected), "{errors:?}");
    }
    Ok(())
}

#[tokio::test]
async fn a_503_with_its_own_code_logs_where_it_came_from() -> Result<(), Box<dyn std::error::Error>>
{
    let log = EventLog::default();
    let _guard = baukit_test::capture_default(tracing_subscriber::registry().with(log.clone()));
    let app = Router::new().route(
        "/items",
        get(|| async {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "search_unavailable",
                "Try later",
            )
        }),
    );

    answer(app).await?;

    let warnings = log.at(Level::WARN);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    for expected in ["code=\"search_unavailable\"", "error_log_levels.rs:"] {
        assert!(warnings[0].fields.contains(expected), "{warnings:?}");
    }
    Ok(())
}

#[derive(Debug, thiserror::Error)]
#[error("storing the person failed: {0}")]
struct StorePersonError(#[source] sqlx::Error);

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_unique_violation_logs_its_sqlstate_and_no_value()
-> Result<(), Box<dyn std::error::Error>> {
    const MARKER: &str = "marker@example.invalid";
    let database = baukit_test::PostgresTestOptions::new().start().await?;
    let pool = sqlx::PgPool::connect(database.connection_url()).await?;
    sqlx::raw_sql("CREATE TABLE people (email TEXT CONSTRAINT one_per_email UNIQUE)")
        .execute(&pool)
        .await?;
    let violation = async |pool: &sqlx::PgPool| {
        sqlx::query("INSERT INTO people VALUES ($1), ($1)")
            .bind(MARKER)
            .execute(pool)
            .await
            .map_err(StorePersonError)
            .err()
    };
    let raw = violation(&pool).await.ok_or("no violation")?;
    assert!(format!("{raw:?}").contains(MARKER), "{raw:?}");

    type Build = fn(StorePersonError) -> ApiError;
    let answers: [Build; 3] = [
        |error| ApiError::unavailable(Duration::from_secs(5)).with_cause(error),
        |error| {
            ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "people_down", "Try later")
                .with_cause(error)
        },
        ApiError::internal,
    ];
    for build in answers {
        let log = EventLog::default();
        let _guard = baukit_test::capture_default(tracing_subscriber::registry().with(log.clone()));
        let error = violation(&pool).await.ok_or("no violation")?;
        let response = build(error).into_response();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await?;
        let body = String::from_utf8(body.to_vec())?;

        assert!(!body.contains(MARKER) && !body.contains("23505"), "{body}");
        let errors = log.at(Level::ERROR);
        assert_eq!(errors.len(), 1, "{errors:?}");
        let fields = &errors[0].fields;
        assert!(
            fields.contains(
                "storing the person failed: SQLSTATE 23505, table people, constraint one_per_email"
            ),
            "{fields}"
        );
        assert!(!fields.contains(MARKER), "{fields}");
    }
    Ok(())
}

async fn database_is_down() -> ApiError {
    ApiError::unavailable(Duration::from_secs(5)).service_wide()
}

#[tokio::test]
async fn an_unavailable_answer_logs_where_it_came_from() -> Result<(), Box<dyn std::error::Error>> {
    let log = EventLog::default();
    let _guard = baukit_test::capture_default(tracing_subscriber::registry().with(log.clone()));
    let app = finalize(
        Router::new().route("/items", get(database_is_down)),
        HttpOptions::default(),
    );

    let response = app
        .oneshot(
            Request::builder()
                .uri("/items?secret=1")
                .body(Body::empty())?,
        )
        .await?;

    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let warnings = log.at(Level::WARN);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    let fields = &warnings[0].fields;
    for expected in ["error_log_levels.rs:", "retry_after_s=5"] {
        assert!(fields.contains(expected), "{fields}");
    }
    assert!(!fields.contains("secret"), "{fields}");
    Ok(())
}
