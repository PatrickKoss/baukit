#![cfg(test)]

mod address_policy_vectors;
mod cancelled_calls;
mod cassette;
mod circuit_breaker;
mod connector;
mod endpoint;
mod error_headers;
mod extra_root_certificates;
#[path = "grpc/main.rs"]
mod grpc;
mod guarded_client;
mod host_allowlist;
mod host_origin;
mod startup_metrics;
mod telemetry_redaction;
mod trace_propagation;
mod unguarded_calls;
#[cfg(unix)]
mod unix_socket;
mod vendor_retry_headers;
