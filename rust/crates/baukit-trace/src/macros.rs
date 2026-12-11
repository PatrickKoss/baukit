/// Emits one protocol event as a `tracing` span event and, with the
/// `trace-validation` feature, also awaits the sink.
///
/// ```ignore
/// trace_event!(sink, model: "JobLease", node: worker_id, event: "Claim",
///     otel: { attempt: attempt, kind: kind.as_str() },
///     args: { job: job_id },
///     state: { status: "running", attempt: attempt });
/// ```
///
/// A leading `seq: n,` writes the line with a caller-supplied `seq` through
/// `TraceSink::emit_with_seq`, for events whose order a shared source such as
/// a database sequence decides.
///
/// An optional `vc: { "w1" => 3, "api" => 5 },` goes after `event`, and an
/// optional `otel: { key: value },` after that. `sink` is any expression whose
/// type implements `TraceSink`; the macro borrows it.
///
/// Every call emits a `tracing` event with target `baukit::protocol` on the
/// current span, carrying `protocol.model`, `protocol.node`, `protocol.event`
/// and one `protocol.<key>` per `otel` entry. `args`, `state` and `vc` never
/// reach it, so only put values in `otel` that may leave the process: enum
/// states and counts, never ids of people, sessions or jobs. Outside a span the
/// event is skipped. With the `trace-validation` feature off the macro
/// evaluates no other argument.
#[cfg(feature = "trace-validation")]
#[macro_export]
macro_rules! trace_event {
    (
        $sink:expr,
        seq: $seq:expr,
        model: $model:expr,
        node: $node:expr,
        event: $event:expr,
        $(vc: { $($vk:expr => $vv:expr),* $(,)? },)?
        $(otel: { $($ok:ident : $ov:expr),* $(,)? },)?
        args: { $($ak:ident : $av:expr),* $(,)? },
        state: { $($sk:ident : $sv:expr),* $(,)? } $(,)?
    ) => {{
        $crate::__protocol_event!($model, $node, $event, { $($($ok: $ov),*)? });
        $crate::TraceSink::emit_with_seq(
            &$sink,
            $crate::TraceRecord::new($model, $node, $event)
                $(.with_vc([$(($vk, $vv)),*]))?
                $(.arg(stringify!($ak), $av))*
                $(.state(stringify!($sk), $sv))*,
            $seq,
        )
        .await
    }};
    (
        $sink:expr,
        model: $model:expr,
        node: $node:expr,
        event: $event:expr,
        $(vc: { $($vk:expr => $vv:expr),* $(,)? },)?
        $(otel: { $($ok:ident : $ov:expr),* $(,)? },)?
        args: { $($ak:ident : $av:expr),* $(,)? },
        state: { $($sk:ident : $sv:expr),* $(,)? } $(,)?
    ) => {{
        $crate::__protocol_event!($model, $node, $event, { $($($ok: $ov),*)? });
        $crate::TraceSink::emit(
            &$sink,
            $crate::TraceRecord::new($model, $node, $event)
                $(.with_vc([$(($vk, $vv)),*]))?
                $(.arg(stringify!($ak), $av))*
                $(.state(stringify!($sk), $sv))*,
        )
        .await
    }};
}

/// Emits only the `tracing` protocol event because the `trace-validation`
/// feature is off. The sink, `seq`, `vc`, `args` and `state` are never evaluated.
#[cfg(not(feature = "trace-validation"))]
#[macro_export]
macro_rules! trace_event {
    (
        $sink:expr,
        $(seq: $seq:expr,)?
        model: $model:expr,
        node: $node:expr,
        event: $event:expr,
        $(vc: { $($vk:expr => $vv:expr),* $(,)? },)?
        $(otel: { $($ok:ident : $ov:expr),* $(,)? },)?
        args: { $($ak:ident : $av:expr),* $(,)? },
        state: { $($sk:ident : $sv:expr),* $(,)? } $(,)?
    ) => {
        $crate::__protocol_event!($model, $node, $event, { $($($ok: $ov),*)? })
    };
}
