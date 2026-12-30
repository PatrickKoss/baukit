use super::*;
use std::sync::Mutex;

use tracing_subscriber::layer::SubscriberExt as _;

#[derive(Clone, Default)]
struct ErrorLines(Arc<Mutex<Vec<String>>>);

struct Fields(String);

impl tracing::field::Visit for Fields {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.0.push_str(&format!("{}={value:?} ", field.name()));
    }
}

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for ErrorLines {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        if *event.metadata().level() == tracing::Level::ERROR {
            let mut fields = Fields(String::new());
            event.record(&mut fields);
            self.0.lock().expect("lines").push(fields.0);
        }
    }
}

#[tokio::test]
async fn a_broken_rate_limit_store_writes_one_line_with_its_cause() -> Result<(), Box<dyn Error>> {
    let issuer = MockOidcServer::start().await?;
    let config = config(&issuer);
    let app = router(
        config.clone(),
        verifier(&config).await?,
        McpServices::new(Arc::new(IdentityTool)),
        Arc::new(UnavailableStore),
        Arc::new(JwtOnlyPolicy),
    )
    .await?;
    let valid =
        issuer.mint(&issuer.claims("alice", &config.resource_url, Duration::from_secs(300))?)?;
    for (token, expected) in [
        (valid.as_str(), StatusCode::SERVICE_UNAVAILABLE),
        ("not-a-token", StatusCode::UNAUTHORIZED),
    ] {
        let lines = ErrorLines::default();
        let _guard =
            baukit_test::capture_default(tracing_subscriber::registry().with(lines.clone()));

        let (status, _, body) = send(&app, Some(token), list()).await?;

        assert_eq!(status, expected);
        assert!(!body.to_string().contains("private storage details"));
        let lines = lines.0.lock().expect("lines").clone();
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].contains("private storage details"), "{lines:?}");
        assert!(!lines[0].contains(token), "{lines:?}");
    }
    Ok(())
}
