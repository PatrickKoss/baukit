//! The tables that baukit crates ship and whose rows expire.

/// A call that purges a table, by itself or as part of a list of purges.
pub(super) enum PurgeCall {
    /// A path that starts with the crate and contains the name.
    Function(&'static str, &'static str),
    /// A method call in a file that names the crate or the port.
    Method(&'static str, &'static str),
    /// A call of a method that the crate defines on its store. The store may come from another file.
    StoreMethod(&'static str, &'static str),
}

pub(super) struct CrateTable {
    pub(super) table: &'static str,
    /// What the crate's first migration of the table creates. A table of the same name without all of
    /// them belongs to the product.
    pub(super) columns: &'static [&'static str],
    /// The call a finding asks for.
    pub(super) purge: &'static str,
    pub(super) calls: &'static [PurgeCall],
}

pub(super) const CRATE_TABLES: [CrateTable; 16] = [
    CrateTable {
        table: "baukit_auth_browser_sessions",
        columns: &[
            "id",
            "secret_hash",
            "family_id",
            "subject",
            "key_version",
            "refresh_token",
            "id_token",
            "created_at",
            "last_used_at",
            "idle_expires_at",
            "absolute_expires_at",
            "revoked_at",
            "rotated_to",
            "grace_access_token",
            "grace_expires_at",
            "grace_until",
        ],
        purge: "baukit_auth::purges",
        calls: &[
            PurgeCall::Function("baukit_auth", "purges"),
            PurgeCall::Function("baukit_auth", "purge_browser_sessions"),
        ],
    },
    CrateTable {
        table: "api_tokens",
        columns: &[
            "id",
            "owner_id",
            "name",
            "token_hash",
            "token_prefix",
            "grants",
            "created_at",
            "expires_at",
            "last_used_at",
            "revoked_at",
        ],
        purge: "baukit_auth::purges",
        calls: &[
            PurgeCall::Function("baukit_auth", "purges"),
            PurgeCall::Function("baukit_auth", "purge_inactive_api_tokens"),
        ],
    },
    CrateTable {
        table: "credential_usage",
        columns: &["owner_id", "credential_id", "day", "writes", "spent"],
        purge: "baukit_auth::purges",
        calls: &[
            PurgeCall::Function("baukit_auth", "purges"),
            PurgeCall::Function("baukit_auth", "purge_credential_usage"),
        ],
    },
    CrateTable {
        table: "spend_holds",
        columns: &[
            "owner_id",
            "operation_id",
            "credential_id",
            "day",
            "units",
            "returned_at",
        ],
        purge: "baukit_auth::purges",
        calls: &[
            PurgeCall::Function("baukit_auth", "purges"),
            PurgeCall::Function("baukit_auth", "purge_spend_holds"),
        ],
    },
    CrateTable {
        table: "pending_actions",
        columns: &[
            "id",
            "owner_id",
            "via_kind",
            "credential_id",
            "kind",
            "permissions",
            "payload",
            "payload_hash",
            "created_at",
            "expires_at",
            "decided_at",
            "state",
            "refused_at",
            "refusal",
        ],
        purge: "baukit_auth::purges",
        calls: &[
            PurgeCall::Function("baukit_auth", "purges"),
            PurgeCall::Function("baukit_auth", "purge_pending_actions"),
        ],
    },
    CrateTable {
        table: "job_outbox",
        columns: &[
            "id",
            "job_type",
            "payload",
            "status",
            "attempts",
            "max_attempts",
            "run_after",
            "locked_by",
            "locked_until",
            "idempotency_key",
            "last_error",
            "cancel_requested_at",
            "created_at",
            "updated_at",
        ],
        purge: "baukit_jobs::PostgresJobStore::purges",
        calls: &[
            PurgeCall::StoreMethod("baukit_jobs", "purges"),
            PurgeCall::StoreMethod("baukit_jobs", "cleanup_terminal_jobs"),
        ],
    },
    CrateTable {
        table: "push_delivery_claims",
        columns: &["owner_id", "local_date", "kind", "claimed_at"],
        purge: "baukit_push::purges",
        calls: &[
            PurgeCall::Function("baukit_push", "purges"),
            PurgeCall::Function("baukit_push", "purge_delivery_claims"),
            PurgeCall::Method("DeliveryClaimStore", "purge"),
        ],
    },
    CrateTable {
        table: "push_pending_receipts",
        columns: &["ticket_id", "token", "sent_at", "due_at"],
        purge: "baukit_push::purges",
        calls: &[
            PurgeCall::Function("baukit_push", "purges"),
            PurgeCall::Method("PendingReceiptStore", "purge"),
        ],
    },
    CrateTable {
        table: "oauth_states",
        columns: &[
            "state_hash",
            "binding_hash",
            "user_id",
            "provider",
            "redirect",
            "pkce_verifier",
            "expires_at",
        ],
        purge: "baukit_integrations::oauth_state::postgres::purges",
        calls: &[
            PurgeCall::Function("baukit_integrations", "purges"),
            PurgeCall::Method("OAuthStateStore", "purge_expired"),
        ],
    },
    CrateTable {
        table: "oauth_states_used",
        columns: &["state_hash", "expires_at"],
        purge: "baukit_integrations::oauth_state::postgres::purges",
        calls: &[
            PurgeCall::Function("baukit_integrations", "purges"),
            PurgeCall::Method("OAuthStateStore", "purge_expired"),
        ],
    },
    CrateTable {
        table: "platform_inbound_receipts",
        columns: &["event_id", "body_hash", "received_at"],
        purge: "baukit_suite::platform::purges",
        calls: &[
            PurgeCall::Function("baukit_suite", "purges"),
            PurgeCall::StoreMethod("baukit_suite", "purge_received_before"),
        ],
    },
    CrateTable {
        table: "data_subject_operations",
        columns: &[
            "id",
            "kind",
            "client_id",
            "key_hash",
            "request_hash",
            "subject_reference",
            "status",
            "categories",
            "restrictions",
            "parts",
            "receipt",
            "error_code",
            "created_at",
            "completed_at",
            "identity_deletion_started_at",
            "purge_after",
        ],
        purge: "baukit_data_subject::purges",
        calls: &[
            PurgeCall::Function("baukit_data_subject", "purges"),
            PurgeCall::Method("baukit_data_subject", "purge_expired"),
        ],
    },
    CrateTable {
        table: "data_subject_export_parts",
        columns: &[
            "operation_id",
            "part_number",
            "operation_kind",
            "operation_status",
            "json_bytes",
            "sha256",
            "bytes",
            "expires_at",
        ],
        purge: "baukit_data_subject::purges",
        calls: &[
            PurgeCall::Function("baukit_data_subject", "purges"),
            PurgeCall::Method("baukit_data_subject", "purge_expired"),
        ],
    },
    CrateTable {
        table: "baukit_activity_entries",
        columns: &[
            "feed",
            "id",
            "occurred_at",
            "action",
            "outcome",
            "actor_kind",
            "actor_feed",
            "via",
            "via_id",
            "target_kind",
            "target_id",
            "item_count",
        ],
        purge: "baukit_audit::activity_purges",
        calls: &[
            PurgeCall::Function("baukit_audit", "activity_purges"),
            PurgeCall::Method("ActivityLog", "delete_expired"),
        ],
    },
    CrateTable {
        table: "baukit_audit_entries",
        columns: &[
            "tenant_id",
            "seq",
            "occurred_at",
            "data_class",
            "event_type",
            "event_version",
            "subject",
            "payload",
            "payload_digest",
            "prev_hash",
            "hash",
        ],
        purge: "baukit_audit::purges",
        calls: &[
            PurgeCall::Function("baukit_audit", "purges"),
            PurgeCall::Function("baukit_audit", "AuditMaintenanceJob"),
        ],
    },
    CrateTable {
        table: "baukit_idempotency_receipts",
        columns: &[
            "owner",
            "operation",
            "key_digest",
            "fingerprint",
            "finished",
            "status",
            "body",
            "expires_at",
            "forget_at",
        ],
        purge: "baukit_http::idempotency_purges",
        calls: &[
            PurgeCall::Function("baukit_http", "idempotency_purges"),
            PurgeCall::Function("baukit_http", "purge_idempotency_receipts"),
        ],
    },
];
