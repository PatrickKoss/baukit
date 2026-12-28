//! The integration tests of this crate, linked into one program.

mod adapter_vs_fake;
{% if not context.auth_enabled %}mod api_process;
{% endif %}mod app_role;
{% if context.auth_enabled %}mod auth_conformance;
mod browser_session_erasure;
{% endif %}mod composed;
mod config_loader;
mod conformance;
{% if context.auth_enabled %}mod consent_conformance;
mod credentials;
mod data_keys;
{% endif %}mod database_credentials;
{% if context.platform and context.auth_enabled %}mod hub_erasure;
{% endif %}{% if context.auth_enabled %}mod identity_erasure_conformance;
mod identity_readiness;
mod local_realm;
{% endif %}mod log_level_mount;
mod openapi_drift;
{% if context.platform and context.auth_enabled %}mod organization_membership;
{% endif %}{% if context.platform %}mod platform_integration;
{% endif %}mod postgres_integration;
mod postgres_outage;
{% if context.auth_enabled %}mod profile_erasure;
mod provider_config;
{% endif %}{% if context.worker %}mod replay;
mod requeue_mount;
{% endif %}{% if context.auth_enabled and not context.worker %}mod purge_process;
{% endif %}{% if context.auth_oidc %}mod signed_in_processes;
{% endif %}mod simulation;
{% if context.auth_enabled %}mod subject_erasure;
{% endif %}mod support;
{% if context.worker %}mod worker_drain;
mod worker_integration;
mod worker_log_level_mount;
mod worker_process;
{% endif %}