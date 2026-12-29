#![cfg(test)]

mod adapter_vs_fake;
mod cancelled_attempt;
mod clock_skew;
mod completed_attempt;
mod error_text;
mod overflow;
mod postgres;
mod postgres_cancellation;
mod postgres_claim_by_type;
mod postgres_deduplication;
mod postgres_expiry_sweep;
mod postgres_failure_log;
mod postgres_lease;
mod postgres_lease_after_claim;
mod postgres_lease_checks;
mod postgres_lease_renewal;
mod postgres_lock_order;
mod postgres_panicking_job;
mod postgres_pgbouncer;
mod postgres_protocol_events;
mod postgres_reliability;
mod postgres_requeue_keys;
mod postgres_runner;
mod postgres_state_machine;
mod postgres_tenant_payload;
mod postgres_trace_context;
#[cfg(not(feature = "trace-validation"))]
mod postgres_trace_release;
