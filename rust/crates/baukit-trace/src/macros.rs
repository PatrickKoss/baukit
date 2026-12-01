/// Emits one trace event and awaits the sink.
///
/// ```ignore
/// trace_event!(sink, model: "JobLease", node: worker_id, event: "Claim",
///     args: { job: job_id },
///     state: { status: "running", attempt: attempt });
/// ```
///
/// A leading `seq: n,` writes the line with a caller-supplied `seq` through
/// `TraceSink::emit_with_seq`, for events whose order a shared source such as
/// a database sequence decides.
///
/// An optional `vc: { "w1" => 3, "api" => 5 },` goes after `event`. `sink` is
/// any expression whose type implements `TraceSink`; the macro borrows it. With
/// the `trace-validation` feature off the macro expands to nothing, so its
/// arguments are never evaluated.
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
        args: { $($ak:ident : $av:expr),* $(,)? },
        state: { $($sk:ident : $sv:expr),* $(,)? } $(,)?
    ) => {
        $crate::TraceSink::emit_with_seq(
            &$sink,
            $crate::TraceRecord::new($model, $node, $event)
                $(.with_vc([$(($vk, $vv)),*]))?
                $(.arg(stringify!($ak), $av))*
                $(.state(stringify!($sk), $sv))*,
            $seq,
        )
        .await
    };
    (
        $sink:expr,
        model: $model:expr,
        node: $node:expr,
        event: $event:expr,
        $(vc: { $($vk:expr => $vv:expr),* $(,)? },)?
        args: { $($ak:ident : $av:expr),* $(,)? },
        state: { $($sk:ident : $sv:expr),* $(,)? } $(,)?
    ) => {
        $crate::TraceSink::emit(
            &$sink,
            $crate::TraceRecord::new($model, $node, $event)
                $(.with_vc([$(($vk, $vv)),*]))?
                $(.arg(stringify!($ak), $av))*
                $(.state(stringify!($sk), $sv))*,
        )
        .await
    };
}

/// Expands to nothing because the `trace-validation` feature is off.
#[cfg(not(feature = "trace-validation"))]
#[macro_export]
macro_rules! trace_event {
    ($($tokens:tt)*) => {};
}
