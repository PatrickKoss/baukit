use baukit_core::refusal::ExpectedRefusal;
use baukit_telemetry::testing::TraceCapture;
use baukit_trace::log_failure;
use opentelemetry::trace::Status;
use serde_json::Value;

#[derive(Debug, thiserror::Error, PartialEq)]
enum BookingError {
    #[error("no free slot")]
    NoFreeSlot,
    #[error("booking store failed: {0}")]
    Store(String),
}

impl ExpectedRefusal for BookingError {
    fn is_expected_refusal(&self) -> bool {
        match self {
            Self::NoFreeSlot => true,
            Self::Store(_) => false,
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("connection refused")]
struct ConnectionRefused;

impl From<ConnectionRefused> for BookingError {
    fn from(error: ConnectionRefused) -> Self {
        Self::Store(error.to_string())
    }
}

struct Bookings(Result<Option<u32>, ConnectionRefused>);

impl Bookings {
    #[tracing::instrument(skip_all)]
    async fn book(self) -> Result<u32, BookingError> {
        log_failure(async {
            let slot = self.0?;
            slot.ok_or(BookingError::NoFreeSlot)
        })
        .await
    }

    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn book_at_one_level(self) -> Result<u32, BookingError> {
        self.0?.ok_or(BookingError::NoFreeSlot)
    }
}

fn only_line(capture: &TraceCapture) -> Value {
    let lines = capture.log_lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    lines[0].clone()
}

fn status(capture: &TraceCapture, span: &str) -> Status {
    capture.span(span).expect("ended span").status
}

#[tokio::test]
async fn a_refusal_logs_at_info_and_leaves_the_span_without_an_error() {
    let capture = TraceCapture::install();

    let refused = Bookings(Ok(None)).book().await;

    assert_eq!(refused, Err(BookingError::NoFreeSlot));
    let line = only_line(&capture);
    assert_eq!(line["level"], "INFO", "{line}");
    assert_eq!(line["message"], "request refused", "{line}");
    assert_eq!(line["refusal"], "no free slot", "{line}");
    assert_eq!(status(&capture, "book"), Status::Unset);
}

#[tokio::test]
async fn a_fault_of_the_same_method_logs_like_an_instrumented_error() {
    let capture = TraceCapture::install();
    assert!(Bookings(Err(ConnectionRefused)).book().await.is_err());
    let line = only_line(&capture);
    let failed = status(&capture, "book");
    drop(capture);

    let capture = TraceCapture::install();
    let instrumented = Bookings(Err(ConnectionRefused)).book_at_one_level().await;
    assert!(instrumented.is_err());
    let expected = only_line(&capture);

    assert_eq!(line["level"], "WARN", "{line}");
    assert_eq!(line["error"], "booking store failed: connection refused");
    for field in ["level", "error", "message"] {
        assert_eq!(line.get(field), expected.get(field), "{field}");
    }
    assert!(matches!(failed, Status::Error { .. }), "{failed:?}");
    assert_eq!(failed, status(&capture, "book_at_one_level"));
}

#[tokio::test]
async fn success_logs_nothing() {
    let capture = TraceCapture::install();
    assert_eq!(Bookings(Ok(Some(7))).book().await, Ok(7));
    assert!(capture.log_lines().is_empty());
}
