//! Shared integration fixtures and conformance assertions for Baukit services.
//!
//! The crate provides Docker-backed PostgreSQL, direct Redis, and Redis Sentinel
//! fixtures with stop, restart, pause and resume faults, a Toxiproxy fixture for latency
//! and connection faults, compact test tracing, Prometheus contract checks, in-process or network
//! operations-endpoint checks, OpenAPI drift and response assertions, resource-limit
//! conformance checks, lease-table conformance, tombstone purge-horizon conformance, replay-safe mutation conformance,
//! and a mock OIDC/JWKS issuer with JWT fixtures.
//!
//! # Telemetry tests
//!
//! Full `baukit-telemetry` initialization is process-global and cannot be reset,
//! even after shutdown. Put all assertions requiring a real telemetry recorder,
//! subscriber, or exporter in one contract test for that test-binary process and
//! initialize telemetry exactly once there. [`init_test_tracing`] is only a
//! lightweight, exporter-free subscriber helper for tests that need log output;
//! it does not create an isolated telemetry runtime.
//!
//! ```no_run
//! use baukit_test::{JwtClaims, hs256_token, init_test_tracing};
//!
//! init_test_tracing();
//! let claims = JwtClaims::new()
//!     .subject("test-user")
//!     .issuer("test-suite")
//!     .audience("orders-api")
//!     .expires_at(4_102_444_800);
//! let token = hs256_token(b"test-only-secret", &claims)?;
//! assert_eq!(token.split('.').count(), 3);
//! # Ok::<(), baukit_test::JwtFixtureError>(())
//! ```

#![deny(missing_docs)]
#![expect(
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::missing_panics_doc,
    clippy::print_stdout,
    reason = "test-support library: its assertion helpers and conformance scenarios fail the calling test by panicking, and print their reports through libtest's captured stdout"
)]

mod access_table;
mod api_token;
mod auth;
mod auth_negative;
mod client_grant;
mod clock_skew;
mod connector;
mod container_labels;
mod container_start;
mod credential_probe;
mod credential_usage;
mod cross_tenant;
#[cfg(feature = "sqlx-postgres")]
mod cuttable_link;
#[cfg(feature = "data-subject")]
mod data_subject;
#[cfg(feature = "data-subject")]
mod data_subject_conformance;
mod dependency_readiness;
mod differential;
#[cfg(feature = "platform-conformance")]
mod entitlement_cache_conformance;
mod erasure;
mod fault;
#[cfg(test)]
mod fixture_tests;
mod http_client;
mod identity_deleter;
mod identity_erasure;
mod inbox;
#[cfg(feature = "observability")]
mod job_observability;
#[cfg(feature = "job-conformance")]
mod job_store_conformance;
#[cfg(feature = "jobs")]
mod job_tracing;
mod jwt;
mod keycloak;
mod limits;
mod live_row_cap;
mod log_hygiene;
mod metrics;
mod openapi_response;
mod ops;
mod pending_action;
mod permission_table;
mod postgres;
#[cfg(feature = "sqlx-postgres")]
mod postgres_database;
pub mod protocol;
mod pull_conformance;
mod purge_horizon;
mod redis;
mod refusing_port;
#[cfg(feature = "sqlx-postgres")]
mod rejected_value;
pub mod replay;
mod replay_safe_mutation;
#[cfg(feature = "observability")]
mod route_observability;
#[cfg(feature = "observability")]
mod route_tracing;
mod same_key_race;
mod security_probe;
#[cfg(feature = "test-support")]
mod seeded_secret_rng;
mod selectable_objects;
mod sim_clock;
mod stable_ports;
#[cfg(feature = "sqlx-postgres")]
mod subject_erasure;
mod toxiproxy;
#[cfg(feature = "observability")]
mod trace_continuity;
mod tracing;
mod webhook;

pub use access_table::{
    AccessTableCaller, AccessTableReport, AccessTableViolations, assert_access_table,
    assert_access_table_with_callers, check_access_table, check_access_table_with_callers,
};
pub use api_token::InMemoryApiTokenStore;
pub use auth::{
    AuthConformanceError, assert_auth_router_conformance, check_auth_router_conformance,
};
pub use auth_negative::{
    AuthNegativeCase, AuthNegativeError, AuthNegativeReport, InvalidCredential,
    assert_auth_negative_suite, check_auth_negative_suite,
};
pub use baukit_core::fake::{FirstSeen, IdTaken, postgres_timestamp};
pub use baukit_openapi::{
    SchemaError as OpenApiDriftError, assert_camel_case_names as assert_openapi_camel_case,
    assert_no_drift as assert_openapi_no_drift, check_camel_case_names as check_openapi_camel_case,
    check_no_drift as check_openapi_no_drift,
};
/// Captures spans and JSON log lines on the current thread for the observability helpers.
#[cfg(feature = "observability")]
pub use baukit_telemetry::testing::TraceCapture;
pub use client_grant::InMemoryClientGrantStore;
pub use clock_skew::{CLOCK_SKEW, ClockSkewError, SkewedClock, check_clock_skew};
pub use connector::{
    FAKE_SIGNATURE_HEADER, FakeConnector, FakeConnectorResponse, FakeConnectorScenario,
    UnknownScenario,
};
pub use container_labels::container_labels;
pub use container_start::{
    CONTAINER_CREATE_TIMEOUT, CONTAINER_INSPECT_TIMEOUT, ContainerStep, ContainerStepTimeout,
    IMAGE_INSPECT_TIMEOUT, IMAGE_PULL_TIMEOUT, InspectContainer, StartContainer,
};
pub use credential_probe::{
    CredentialProbeConformanceCases, CredentialProbeConformanceError, ScriptedCredentialProbeHttp,
    ScriptedCredentialProbeResponse, assert_credential_probe_conformance,
    check_credential_probe_conformance,
};
pub use credential_usage::{InMemoryCredentialUsage, SpendRefusal};
pub use cross_tenant::{
    CrossTenantCase, CrossTenantError, CrossTenantReport, assert_cross_tenant_denied,
    check_cross_tenant_denied,
};
#[cfg(feature = "sqlx-postgres")]
pub use cuttable_link::CuttableLink;
#[cfg(feature = "data-subject")]
pub use data_subject::{
    DataSubjectFault, DataSubjectOutcome, DataSubjectScript, DataSubjectScriptError,
    DataSubjectTargetOptions, DataSubjectTargetServer, DataSubjectTokenId,
    ReceivedDataSubjectRequest,
};
#[cfg(feature = "data-subject")]
pub use data_subject_conformance::{
    DataSubjectConformanceAdapter, DataSubjectConformanceError, DataSubjectEndpoint,
    DataSubjectTestClient, DataSubjectTestSubject, assert_data_subject_conformance,
    check_data_subject_conformance,
};
pub use dependency_readiness::{
    DependencyFault, DependencyReadinessCase, DependencyReadinessError,
    assert_dependency_readiness, check_dependency_readiness,
};
pub use differential::{
    DifferentialConfig, DifferentialError, DifferentialRng, DifferentialSubject, DivergentStep,
    assert_differential, check_differential,
};
#[cfg(feature = "platform-conformance")]
pub use entitlement_cache_conformance::{
    EntitlementCacheConformanceError, assert_entitlement_cache_conformance,
    check_entitlement_cache_conformance,
};
pub use erasure::{
    CleanupKind, ErasureConformanceError, OwnedResourceCheck, ProductProfileErasureAdapter,
    check_product_profile_erasure_conformance,
};
pub use fault::{FaultError, PostgresFault, RedisFault, reserve_host_port};
pub use http_client::test_http_client;
pub use identity_deleter::FakeIdentityAccountDeleter;
pub use identity_erasure::{
    IdentityErasureAdapter, IdentityErasureConformanceError, IdentityErasureRequest,
    IdentityErasureResponse, IdentityErasureRoutes, IdentityErasureSnapshot,
    check_identity_erasure_conformance,
};
pub use inbox::{
    InboxConformanceCases, InboxConformanceError, InboxDelivery, InboxDisposition, InboxFault,
    InboxFuture, InboxReceipt, InboxScope, InboxState, PostgresInboxPort,
    assert_postgres_inbox_conformance, check_postgres_inbox_conformance,
};
#[cfg(feature = "observability")]
pub use job_observability::{
    JobObservabilityError, assert_job_observability, check_job_observability,
};
#[cfg(feature = "job-conformance")]
pub use job_store_conformance::{
    JobStoreConformanceError, assert_job_store_conformance, check_job_store_conformance,
};
#[cfg(feature = "jobs")]
pub use job_tracing::{JobsTracedError, assert_jobs_traced, check_jobs_traced};
pub use jwt::{
    JwtClaims, JwtFixtureError, MockClientAuth, MockOidcServer, MockOidcSession,
    MockWrongSecretAnswer, authorization_header, hs256_token, rs256_token, rs256_token_with_key_id,
    unsigned_token,
};
pub use keycloak::{
    KeycloakLogin, KeycloakTestContainer, KeycloakTestError, KeycloakTestOptions,
    SHARED_KEYCLOAK_ADMIN_PASSWORD_VAR, SHARED_KEYCLOAK_ADMIN_USERNAME_VAR,
    SHARED_KEYCLOAK_URL_VAR,
};
pub use limits::{
    LimitsConformanceError, LiveRowLimitAdapter, NamedIngress, NamedOutput,
    assert_ingress_reason_code_parity, assert_limit_boundaries, assert_reason_code_conformance,
    assert_soft_delete_capacity_reuse, assert_update_at_capacity, check_ingress_reason_code_parity,
    check_limit_boundaries, check_reason_code_conformance, check_soft_delete_capacity_reuse,
    check_update_at_capacity,
};
pub use live_row_cap::{
    LiveRowCapConformanceCases, LiveRowCapConformanceError, PostgresLiveRowCapAdapter,
    assert_postgres_live_row_cap_conformance, check_postgres_live_row_cap_conformance,
};
pub use log_hygiene::{LogHygieneError, assert_log_hygiene, check_log_hygiene};
pub use metrics::{
    MetricsConformanceError, MetricsConformanceOptions, assert_metrics_conformance,
    assert_metrics_conformance_with_options, check_metrics_conformance,
    check_metrics_conformance_with_options,
};
pub use openapi_response::{
    ObservedRequest, ObservedResponse, OpenApiContractError, assert_request_matches_openapi,
    assert_response_matches_openapi, check_request_matches_openapi, check_response_matches_openapi,
};
pub use ops::{
    OpsConformanceError, assert_ops_base_url_conformance, assert_ops_router_conformance,
    check_ops_base_url_conformance, check_ops_router_conformance,
};
pub use pending_action::InMemoryPendingActionStore;
pub use permission_table::{
    Access, Caller, PermissionError, PermissionReport, PermissionTable, assert_permission_table,
    check_permission_table,
};
pub use postgres::{
    EXTERNAL_DATABASE_URL_VAR, PostgresTestContainer, PostgresTestError, PostgresTestOptions,
    SHARED_SERVER_URL_VAR, start_postgres,
};
#[cfg(feature = "sqlx-postgres")]
pub use postgres::{
    ForeignKeyDeleteMismatch, audit_user_root_foreign_keys, nested_loop_connect_options,
    start_postgres_with_migrations, start_postgres_with_owner_migrations,
};
#[cfg(feature = "sqlx-postgres")]
pub use postgres_database::{
    PostgresAppRole, PostgresDatabaseName, PostgresMigrationOwner, PostgresTestDatabase,
    PostgresTestDatabases,
};
pub use pull_conformance::{
    PULL_CONFORMANCE_TABLES, PullConformanceAdapter, PullConformanceCursor, PullConformanceError,
    PullConformanceOptions, PullConformancePage, PulledRow, assert_pull_conformance,
    assert_pull_conformance_with, check_pull_conformance, check_pull_conformance_with,
};
pub use purge_horizon::{
    PullPause, PurgeHorizonAdapter, PurgeHorizonConformanceError, PurgeHorizonPage,
    PurgeHorizonPull, assert_purge_horizon_conformance, check_purge_horizon_conformance,
};
pub use redis::{
    REDIS_IMAGE_TAG, RedisSentinelTestContainer, RedisTestContainer, RedisTestError,
    RedisTestOptions, SHARED_REDIS_URL_VAR, start_redis, start_redis_sentinel,
    start_redis_with_stable_port,
};
pub use refusing_port::RefusingPort;
#[cfg(all(feature = "observability", feature = "sqlx-postgres"))]
pub use rejected_value::assert_failure_logged_once;
#[cfg(feature = "sqlx-postgres")]
pub use rejected_value::rejected_value_error;
pub use replay_safe_mutation::{
    CommitCheckpoint, InjectedRollback, ReplayConformanceError, ReplayConformanceInputs,
    ReplayOperation, ReplayOutcome, ReplayRequest, ReplaySafeMutationAdapter, ReplaySnapshot,
    assert_replay_safe_mutation_conformance, check_replay_safe_mutation_conformance,
};
#[cfg(feature = "observability")]
pub use route_observability::{
    RouteObservabilityCase, RouteObservabilityError, RouteObservabilityReport,
    assert_route_observability, check_route_observability,
};
#[cfg(feature = "observability")]
pub use route_tracing::{
    PLACEHOLDER_PATH_VALUE, RoutesTracedError, assert_routes_traced, check_routes_traced,
};
pub use same_key_race::{SameKeyGate, SameKeyRaceError, assert_same_key_race, check_same_key_race};
pub use security_probe::{OperationFixtures, RouteExclusion, SecurityTarget};
#[cfg(feature = "test-support")]
pub use seeded_secret_rng::SeededSecretRng;
pub use selectable_objects::InMemorySelectableObjects;
pub use sim_clock::SimClock;
pub use stable_ports::start_with_stable_ports;
#[cfg(feature = "sqlx-postgres")]
pub use subject_erasure::{
    KeptSubjectRows, SeededSubject, SubjectErasureError, SubjectRows, assert_subject_erased,
    check_subject_erased,
};
pub use toxiproxy::{
    Toxic, ToxicDirection, Toxiproxy, ToxiproxyError, ToxiproxyProxy, start_toxiproxy,
};
#[cfg(feature = "observability")]
pub use trace_continuity::{
    TraceContinuityCase, TraceContinuityError, assert_trace_continuity, check_trace_continuity,
};
pub use tracing::{capture_default, init_test_tracing, with_capture};
pub use webhook::{
    MAX_SCRIPTED_WEBHOOK_BODY_BYTES, ReceivedWebhookRequest, ScriptedWebhookReceiver,
    ScriptedWebhookResponse,
};

// Compiles the README's examples so they cannot drift from the API.
#[doc = include_str!("../README.md")]
#[cfg(doctest)]
struct ReadmeDoctests;

pub mod assertions;
#[cfg(feature = "suite")]
pub mod suite;
