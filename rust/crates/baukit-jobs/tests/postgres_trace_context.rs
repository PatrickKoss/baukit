#![cfg(test)]
//! OB-1: a job keeps the trace of the request that enqueued it.

use std::{error::Error, path::PathBuf, sync::Arc, time::Duration};

use baukit_jobs::{
    ClaimedJob, JobCancellation, JobError, JobHandler, JobStore as _, NewJob, PostgresJobStore,
    WorkerConfig, WorkerRunner,
};
use baukit_runtime::ShutdownToken;
use baukit_telemetry::{
    OpenTelemetrySpanExt as _,
    opentelemetry::trace::{TraceContextExt as _, TraceId},
    scope_request_id,
    testing::TraceCapture,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::sync::mpsc;
use uuid::Uuid;

const KIND: &str = "traced.job";
const REQUEST_ID: &str = "req-ob1";
const RAN: &str = "traced job ran";
const WAIT_LIMIT: Duration = Duration::from_secs(15);

struct LoggingHandler(mpsc::UnboundedSender<Uuid>);

impl JobHandler for LoggingHandler {
    fn job_types(&self) -> &'static [&'static str] {
        &[KIND]
    }

    fn handle<'a>(
        &'a self,
        job: &'a ClaimedJob,
        _cancellation: JobCancellation,
    ) -> impl Future<Output = Result<(), JobError>> + Send {
        tracing::info!(name = job.payload["name"].as_str(), "{RAN}");
        let sent = self.0.send(job.id);
        async move { sent.map_err(|_| JobError::permanent("test receiver closed")) }
    }
}

fn current_trace_id() -> TraceId {
    tracing::Span::current()
        .context()
        .span()
        .span_context()
        .trace_id()
}

async fn enqueue_inside_request(
    store: &PostgresJobStore,
) -> Result<(Uuid, TraceId), Box<dyn Error>> {
    let request = tracing::info_span!("http.request", request_id = REQUEST_ID);
    let _entered = request.enter();
    let trace_id = current_trace_id();
    let enqueue = async {
        store
            .enqueue(NewJob::new(KIND, json!({"name": "traced"}), 3))
            .await
    };
    let job = scope_request_id(REQUEST_ID.to_owned(), enqueue).await?.job;
    Ok((job.id, trace_id))
}

async fn run_until_done(store: Arc<PostgresJobStore>, jobs: usize) -> Result<(), Box<dyn Error>> {
    let (sender, mut done) = mpsc::unbounded_channel();
    let shutdown = ShutdownToken::new(WAIT_LIMIT);
    let config = WorkerConfig {
        worker_id: "trace-worker".to_owned(),
        poll_interval: Duration::from_millis(10),
        ..WorkerConfig::default()
    };
    let runner = WorkerRunner::new(store, Arc::new(LoggingHandler(sender)), config)?;
    let task = tokio::spawn(runner.run(shutdown.clone()));
    tokio::time::timeout(WAIT_LIMIT, async {
        for _ in 0..jobs {
            done.recv().await;
        }
    })
    .await?;
    shutdown.trigger();
    task.await??;
    Ok(())
}

async fn stored_context(pool: &PgPool, id: Uuid) -> Result<Option<Value>, sqlx::Error> {
    sqlx::query_scalar("SELECT trace_context FROM job_outbox WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn job_span_links_to_the_enqueuing_trace_and_restores_the_request_id()
-> Result<(), Box<dyn Error>> {
    let capture = TraceCapture::install();
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let container = baukit_test::start_postgres_with_migrations(migrations).await?;
    let pool = PgPool::connect(container.connection_url()).await?;
    let store = Arc::new(PostgresJobStore::new(pool.clone()));

    let (traced, request_trace) = enqueue_inside_request(&store).await?;
    let untraced = store
        .enqueue(NewJob::new(KIND, json!({"name": "untraced"}), 3))
        .await?
        .job
        .id;

    let Some(stored) = stored_context(&pool, traced).await? else {
        panic!("the traced job stores its context");
    };
    assert_eq!(stored["request_id"], REQUEST_ID);
    let traceparent = stored["traceparent"].as_str().unwrap_or_default();
    assert!(
        traceparent.starts_with(&format!("00-{request_trace}-")),
        "{traceparent}"
    );
    assert_eq!(stored_context(&pool, untraced).await?, None);

    run_until_done(Arc::clone(&store), 2).await?;

    let job_spans: Vec<_> = capture
        .finished_spans()
        .into_iter()
        .filter(|span| span.name == format!("job {KIND}"))
        .collect();
    assert_eq!(job_spans.len(), 2);
    let (linked, unlinked): (Vec<_>, Vec<_>) = job_spans
        .into_iter()
        .partition(|span| !span.links.is_empty());
    let [linked] = linked.as_slice() else {
        panic!("exactly one job span carries a link");
    };
    let link_traces: Vec<TraceId> = linked
        .links
        .iter()
        .map(|link| link.span_context.trace_id())
        .collect();
    assert_eq!(link_traces, [request_trace]);
    assert_ne!(
        linked.span_context.trace_id(),
        request_trace,
        "a link, not a parent"
    );
    assert_eq!(unlinked.len(), 1);

    let lines: Vec<Value> = capture
        .log_lines()
        .into_iter()
        .filter(|line| line["message"] == RAN)
        .collect();
    let line_for = |name: &str| lines.iter().find(|line| line["name"] == name).cloned();
    let (Some(traced_line), Some(untraced_line)) = (line_for("traced"), line_for("untraced"))
    else {
        panic!("both jobs logged: {lines:?}");
    };
    assert_eq!(traced_line["request_id"], REQUEST_ID);
    assert_eq!(
        traced_line["trace_id"],
        linked.span_context.trace_id().to_string()
    );
    assert!(untraced_line.get("request_id").is_none());

    pool.close().await;
    drop(container);
    Ok(())
}
