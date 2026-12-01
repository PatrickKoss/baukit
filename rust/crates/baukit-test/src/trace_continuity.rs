use std::fmt;

use opentelemetry::trace::{SpanId, TraceId};
use opentelemetry_sdk::trace::SpanData;

use crate::route_observability::span_attribute;

const EGRESS_SPAN: &str = "egress.request";

/// The request, job kind and outbound call one trace must connect.
#[derive(Clone, Debug)]
pub struct TraceContinuityCase {
    request_span: String,
    job_kind: String,
    egress_span: String,
}

impl TraceContinuityCase {
    /// Follows the server span named `request_span`, such as `POST /items`,
    /// to the `job {job_kind}` span it enqueued.
    #[must_use]
    pub fn new(request_span: impl Into<String>, job_kind: impl Into<String>) -> Self {
        Self {
            request_span: request_span.into(),
            job_kind: job_kind.into(),
            egress_span: EGRESS_SPAN.to_owned(),
        }
    }

    /// Names the outbound client span. Defaults to `egress.request`, the span
    /// `baukit-egress` opens for every call.
    #[must_use]
    pub fn egress_span(mut self, name: impl Into<String>) -> Self {
        self.egress_span = name.into();
        self
    }

    fn job_span(&self) -> String {
        format!("job {}", self.job_kind)
    }
}

/// Links in the request-to-job-to-egress chain that did not hold.
#[derive(Debug, Eq, PartialEq, thiserror::Error)]
pub struct TraceContinuityError {
    /// One entry per broken link.
    pub violations: Vec<String>,
}

impl fmt::Display for TraceContinuityError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(formatter, "trace continuity failed:")?;
        for violation in &self.violations {
            writeln!(formatter, "- {violation}")?;
        }
        Ok(())
    }
}

/// Checks that one request's trace reaches the job it enqueued and that job's outbound call.
///
/// `spans` are the ended spans from the in-memory exporter
/// (`baukit_telemetry::testing::TraceCapture::finished_spans`), and
/// `outbound_traceparents` the `traceparent` headers the outbound receiver saw.
/// The helper requires:
///
/// - the request span to exist and carry `request_id`;
/// - the `job {kind}` span to be a new root with a span link to a span of the
///   request's trace, which proves the enqueue ran inside that trace;
/// - `request_id` on the job span to equal the request's;
/// - an egress span in the job's trace;
/// - an outbound `traceparent` naming that egress span in the job's trace.
///
/// # Errors
///
/// Returns every link that did not hold.
pub fn check_trace_continuity(
    spans: &[SpanData],
    case: &TraceContinuityCase,
    outbound_traceparents: &[String],
) -> Result<(), TraceContinuityError> {
    let mut violations = Vec::new();
    let Some(request) = spans.iter().find(|span| span.name == case.request_span) else {
        return Err(TraceContinuityError {
            violations: vec![format!("no `{}` span was exported", case.request_span)],
        });
    };
    let job_name = case.job_span();
    let Some(job) = spans.iter().find(|span| span.name == job_name) else {
        return Err(TraceContinuityError {
            violations: vec![format!("no `{job_name}` span was exported")],
        });
    };
    let request_trace = request.span_context.trace_id();
    let job_trace = job.span_context.trace_id();
    check_job_link(spans, job, &job_name, request_trace, &mut violations);
    check_request_id(request, job, case, &job_name, &mut violations);
    check_egress(
        spans,
        case,
        &job_name,
        job_trace,
        outbound_traceparents,
        &mut violations,
    );
    if violations.is_empty() {
        Ok(())
    } else {
        Err(TraceContinuityError { violations })
    }
}

/// Panics with every violation [`check_trace_continuity`] finds.
pub fn assert_trace_continuity(
    spans: &[SpanData],
    case: &TraceContinuityCase,
    outbound_traceparents: &[String],
) {
    if let Err(error) = check_trace_continuity(spans, case, outbound_traceparents) {
        panic!("{error}");
    }
}

fn check_job_link(
    spans: &[SpanData],
    job: &SpanData,
    job_name: &str,
    request_trace: TraceId,
    violations: &mut Vec<String>,
) {
    if job.parent_span_id != SpanId::INVALID {
        violations.push(format!(
            "`{job_name}` has a parent; a job run starts a new trace"
        ));
    }
    let enqueued_in_request = job.links.iter().any(|link| {
        link.span_context.trace_id() == request_trace
            && spans.iter().any(|span| {
                span.span_context.trace_id() == request_trace
                    && span.span_context.span_id() == link.span_context.span_id()
            })
    });
    if !enqueued_in_request {
        violations.push(format!(
            "`{job_name}` has no span link to a span of the request trace {request_trace}"
        ));
    }
}

fn check_request_id(
    request: &SpanData,
    job: &SpanData,
    case: &TraceContinuityCase,
    job_name: &str,
    violations: &mut Vec<String>,
) {
    let Some(request_id) = span_attribute(request, "request_id") else {
        violations.push(format!("`{}` has no `request_id`", case.request_span));
        return;
    };
    if span_attribute(job, "request_id").as_deref() != Some(request_id.as_str()) {
        violations.push(format!(
            "`{job_name}` does not carry the request's `request_id`"
        ));
    }
}

fn check_egress(
    spans: &[SpanData],
    case: &TraceContinuityCase,
    job_name: &str,
    job_trace: TraceId,
    outbound_traceparents: &[String],
    violations: &mut Vec<String>,
) {
    let egress: Vec<SpanId> = spans
        .iter()
        .filter(|span| span.name == case.egress_span && span.span_context.trace_id() == job_trace)
        .map(|span| span.span_context.span_id())
        .collect();
    if egress.is_empty() {
        violations.push(format!(
            "no `{}` span in the trace of `{job_name}`",
            case.egress_span
        ));
        return;
    }
    let propagated = outbound_traceparents.iter().any(|header| {
        parse_traceparent(header)
            .is_some_and(|(trace, parent)| trace == job_trace && egress.contains(&parent))
    });
    if !propagated {
        violations.push(format!(
            "no outbound `traceparent` names a `{}` span of trace {job_trace}",
            case.egress_span
        ));
    }
}

fn parse_traceparent(header: &str) -> Option<(TraceId, SpanId)> {
    let mut parts = header.trim().split('-');
    let _version = parts.next()?;
    let trace = TraceId::from_hex(parts.next()?).ok()?;
    let parent = SpanId::from_hex(parts.next()?).ok()?;
    Some((trace, parent))
}

#[cfg(test)]
mod tests {
    use baukit_telemetry::{TraceContext, current_trace_headers, testing::TraceCapture};
    use tracing::Instrument as _;

    use super::*;

    struct Run {
        spans: Vec<SpanData>,
        traceparents: Vec<String>,
    }

    #[derive(Clone, Copy, Default)]
    struct Breakage {
        no_link: bool,
        no_request_id: bool,
        no_outbound_header: bool,
    }

    async fn simulate(breakage: Breakage) -> Run {
        let capture = TraceCapture::install();
        let request = tracing::info_span!(
            "http.request",
            otel.name = "POST /items",
            request_id = "req-continuity",
        );
        let stored = async { TraceContext::capture() }
            .instrument(tracing::info_span!(parent: &request, "enqueue"))
            .await;
        drop(request);

        let job = tracing::info_span!(
            parent: None,
            "job",
            otel.name = "job item.created",
            request_id = tracing::field::Empty,
        );
        if !breakage.no_link {
            stored.link(&job);
        }
        if !breakage.no_request_id {
            job.record("request_id", "req-continuity");
        }
        let traceparents = async {
            let egress = tracing::info_span!("egress.request");
            async {
                current_trace_headers()
                    .into_iter()
                    .filter(|(name, _)| *name == "traceparent")
                    .map(|(_, value)| value)
                    .collect::<Vec<_>>()
            }
            .instrument(egress)
            .await
        }
        .instrument(job)
        .await;
        Run {
            spans: capture.finished_spans(),
            traceparents: if breakage.no_outbound_header {
                Vec::new()
            } else {
                traceparents
            },
        }
    }

    fn case() -> TraceContinuityCase {
        TraceContinuityCase::new("POST /items", "item.created")
    }

    fn violations(run: &Run) -> Vec<String> {
        check_trace_continuity(&run.spans, &case(), &run.traceparents)
            .err()
            .map(|error| error.violations)
            .unwrap_or_default()
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_linked_job_with_a_propagated_egress_call_passes() {
        let run = simulate(Breakage::default()).await;
        assert_eq!(run.traceparents.len(), 1);
        assert_eq!(
            check_trace_continuity(&run.spans, &case(), &run.traceparents),
            Ok(())
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_job_without_a_link_to_the_request_fails() {
        let run = simulate(Breakage {
            no_link: true,
            ..Breakage::default()
        })
        .await;
        let found = violations(&run);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("has no span link"), "{found:?}");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_job_without_the_request_id_fails() {
        let run = simulate(Breakage {
            no_request_id: true,
            ..Breakage::default()
        })
        .await;
        assert_eq!(
            violations(&run),
            ["`job item.created` does not carry the request's `request_id`"]
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn an_outbound_call_without_traceparent_fails() {
        let run = simulate(Breakage {
            no_outbound_header: true,
            ..Breakage::default()
        })
        .await;
        let found = violations(&run);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0].starts_with("no outbound `traceparent`"),
            "{found:?}"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_missing_job_span_fails() {
        let run = simulate(Breakage::default()).await;
        let other = TraceContinuityCase::new("POST /items", "other.kind");
        let error = check_trace_continuity(&run.spans, &other, &run.traceparents);
        assert_eq!(
            error.err().map(|error| error.violations),
            Some(vec!["no `job other.kind` span was exported".to_owned()])
        );
    }

    #[test]
    fn traceparent_parsing_reads_trace_and_parent() {
        let parsed = parse_traceparent("00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01");
        assert_eq!(
            parsed.map(|(trace, span)| (trace.to_string(), span.to_string())),
            Some((
                "4bf92f3577b34da6a3ce929d0e0e4736".to_owned(),
                "00f067aa0ba902b7".to_owned()
            ))
        );
        assert_eq!(parse_traceparent("garbage"), None);
    }
}
