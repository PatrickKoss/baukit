use crate::domain::*;
use crate::ports::SuiteStoreError;
use jiff_sqlx::Timestamp as SqlTimestamp;
use sqlx::FromRow;
use uuid::Uuid;

use super::invalid;

#[derive(FromRow)]
pub(super) struct LinkRow {
    pub(super) id: Uuid,
    pub(super) user_id: Uuid,
    pub(super) peer_app: String,
    pub(super) role: String,
    pub(super) remote_link_id: Uuid,
    pub(super) remote_subject: String,
    pub(super) remote_display_name: Option<String>,
    pub(super) suite_subject: Option<String>,
    pub(super) status: String,
    pub(super) secret_ciphertext: Vec<u8>,
    pub(super) secret_nonce: Vec<u8>,
    pub(super) secret_ring: String,
    pub(super) secret_key_version: i32,
    pub(super) secret_record_id: Uuid,
    pub(super) sends: Vec<String>,
    pub(super) receives: Vec<String>,
    pub(super) share_xp: bool,
    pub(super) reward_mode: String,
    pub(super) delivery_health: String,
    pub(super) consecutive_failures: i32,
    pub(super) next_probe_at: Option<SqlTimestamp>,
    pub(super) failed_probes: i32,
    pub(super) last_delivery_at: Option<SqlTimestamp>,
    pub(super) last_failure_at: Option<SqlTimestamp>,
    pub(super) last_failure_code: Option<String>,
    pub(super) last_received_at: Option<SqlTimestamp>,
    pub(super) created_at: SqlTimestamp,
    pub(super) updated_at: SqlTimestamp,
    pub(super) revoked_at: Option<SqlTimestamp>,
}
fn unreadable<E>(column: &'static str, link: Uuid) -> impl FnOnce(E) -> SuiteStoreError {
    move |_| invalid(format_args!("column {column} of suite link {link}"))
}
impl TryFrom<LinkRow> for SuiteLink {
    type Error = SuiteStoreError;
    fn try_from(r: LinkRow) -> Result<Self, Self::Error> {
        Ok(Self {
            id: r.id,
            user_id: r.user_id,
            peer_app: r.peer_app,
            role: r.role.parse().map_err(unreadable("role", r.id))?,
            remote_link_id: r.remote_link_id,
            remote_subject: r.remote_subject,
            remote_display_name: r.remote_display_name,
            suite_subject: r.suite_subject,
            status: r.status.parse().map_err(unreadable("status", r.id))?,
            secret: EncryptedPayload {
                ciphertext: r.secret_ciphertext,
                nonce: r.secret_nonce,
                ring: r.secret_ring,
                key_version: r.secret_key_version,
                record_id: r.secret_record_id,
            },
            sends: r.sends,
            receives: r.receives,
            share_xp: r.share_xp,
            reward_mode: r
                .reward_mode
                .parse()
                .map_err(unreadable("reward_mode", r.id))?,
            delivery_health: r
                .delivery_health
                .parse()
                .map_err(unreadable("delivery_health", r.id))?,
            consecutive_failures: r
                .consecutive_failures
                .try_into()
                .map_err(unreadable("consecutive_failures", r.id))?,
            next_probe_at: r.next_probe_at.map(SqlTimestamp::to_jiff),
            failed_probes: r
                .failed_probes
                .try_into()
                .map_err(unreadable("failed_probes", r.id))?,
            last_delivery_at: r.last_delivery_at.map(SqlTimestamp::to_jiff),
            last_failure_at: r.last_failure_at.map(SqlTimestamp::to_jiff),
            last_failure_code: r.last_failure_code,
            last_received_at: r.last_received_at.map(SqlTimestamp::to_jiff),
            created_at: r.created_at.to_jiff(),
            updated_at: r.updated_at.to_jiff(),
            revoked_at: r.revoked_at.map(SqlTimestamp::to_jiff),
        })
    }
}
pub(super) fn readable_links(rows: Vec<LinkRow>) -> Vec<SuiteLink> {
    let mut links = Vec::with_capacity(rows.len());
    for row in rows {
        let link_id = row.id;
        match SuiteLink::try_from(row) {
            Ok(link) => links.push(link),
            Err(error) => tracing::warn!(
                %link_id,
                code = "internal_error",
                error = error.cause_without_values(),
                "Skipping corrupt suite erasure revoke"
            ),
        }
    }
    links
}
#[derive(FromRow)]
pub(super) struct RequestRow {
    pub(super) id: Uuid,
    pub(super) user_id: Uuid,
    pub(super) peer_app: String,
    pub(super) state_hash: Vec<u8>,
    pub(super) verifier_ciphertext: Vec<u8>,
    pub(super) verifier_nonce: Vec<u8>,
    pub(super) verifier_ring: String,
    pub(super) verifier_key_version: i32,
    pub(super) verifier_record_id: Uuid,
    pub(super) client_state_nonce: String,
    pub(super) return_url: String,
    pub(super) link_id: Option<Uuid>,
    pub(super) initiator_link_id: Option<Uuid>,
    pub(super) secret_ciphertext: Option<Vec<u8>>,
    pub(super) secret_nonce: Option<Vec<u8>>,
    pub(super) secret_ring: Option<String>,
    pub(super) secret_key_version: Option<i32>,
    pub(super) secret_record_id: Option<Uuid>,
    pub(super) expires_at: SqlTimestamp,
    pub(super) consumed_at: Option<SqlTimestamp>,
    pub(super) created_at: SqlTimestamp,
}
impl TryFrom<RequestRow> for LinkRequest {
    type Error = SuiteStoreError;
    fn try_from(r: RequestRow) -> Result<Self, Self::Error> {
        Ok(Self {
            id: r.id,
            user_id: r.user_id,
            peer_app: r.peer_app,
            state_hash: r
                .state_hash
                .try_into()
                .map_err(|_| invalid("invalid state hash"))?,
            verifier: EncryptedPayload {
                ciphertext: r.verifier_ciphertext,
                nonce: r.verifier_nonce,
                ring: r.verifier_ring,
                key_version: r.verifier_key_version,
                record_id: r.verifier_record_id,
            },
            exchange: match (
                r.initiator_link_id,
                r.secret_ciphertext,
                r.secret_nonce,
                r.secret_ring,
                r.secret_key_version,
                r.secret_record_id,
            ) {
                (None, None, None, None, None, None) => None,
                (
                    Some(link_id),
                    Some(ciphertext),
                    Some(nonce),
                    Some(ring),
                    Some(key_version),
                    Some(record_id),
                ) => Some(PreparedExchange {
                    link_id,
                    secret: EncryptedPayload {
                        ciphertext,
                        nonce,
                        ring,
                        key_version,
                        record_id,
                    },
                }),
                _ => return Err(invalid("incomplete exchange credentials")),
            },
            client_state_nonce: r.client_state_nonce,
            return_url: r.return_url,
            link_id: r.link_id,
            expires_at: r.expires_at.to_jiff(),
            consumed_at: r.consumed_at.map(SqlTimestamp::to_jiff),
            created_at: r.created_at.to_jiff(),
        })
    }
}
#[derive(FromRow)]
pub(super) struct CodeRow {
    pub(super) code_hash: Vec<u8>,
    pub(super) user_id: Uuid,
    pub(super) peer_app: String,
    pub(super) code_challenge: String,
    pub(super) suite_subject: Option<String>,
    pub(super) auto_approved: bool,
    pub(super) link_id: Option<Uuid>,
    pub(super) expires_at: SqlTimestamp,
    pub(super) consumed_at: Option<SqlTimestamp>,
    pub(super) created_at: SqlTimestamp,
}
impl TryFrom<CodeRow> for LinkCode {
    type Error = SuiteStoreError;
    fn try_from(r: CodeRow) -> Result<Self, Self::Error> {
        Ok(Self {
            code_hash: r
                .code_hash
                .try_into()
                .map_err(|_| invalid("invalid code hash"))?,
            user_id: r.user_id,
            peer_app: r.peer_app,
            code_challenge: r.code_challenge,
            suite_subject: r.suite_subject,
            auto_approved: r.auto_approved,
            link_id: r.link_id,
            expires_at: r.expires_at.to_jiff(),
            consumed_at: r.consumed_at.map(SqlTimestamp::to_jiff),
            created_at: r.created_at.to_jiff(),
        })
    }
}

#[derive(sqlx::FromRow)]
pub(super) struct InboxRow {
    pub(super) payload_hash: Vec<u8>,
    pub(super) event_type: String,
    pub(super) occurred_at: jiff_sqlx::Timestamp,
    pub(super) outcome: String,
    pub(super) ledger_entry_id: Option<String>,
}
#[derive(sqlx::FromRow)]
pub(super) struct DeliveryRow {
    pub(super) id: Uuid,
    pub(super) event_type: Option<String>,
    pub(super) status: String,
    pub(super) attempt_count: i32,
    pub(super) last_error: Option<String>,
    pub(super) created_at: jiff_sqlx::Timestamp,
    pub(super) updated_at: jiff_sqlx::Timestamp,
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALUE: &str = "a private note";

    fn row(role: &str) -> LinkRow {
        let now = jiff::Timestamp::UNIX_EPOCH;
        LinkRow {
            id: Uuid::now_v7(),
            user_id: Uuid::now_v7(),
            peer_app: "beta".to_owned(),
            role: role.to_owned(),
            remote_link_id: Uuid::now_v7(),
            remote_subject: "peer-subject".to_owned(),
            remote_display_name: None,
            suite_subject: None,
            status: "active".to_owned(),
            secret_ciphertext: Vec::new(),
            secret_nonce: Vec::new(),
            secret_ring: "suite".to_owned(),
            secret_key_version: 1,
            secret_record_id: Uuid::now_v7(),
            sends: Vec::new(),
            receives: Vec::new(),
            share_xp: false,
            reward_mode: "native".to_owned(),
            delivery_health: "healthy".to_owned(),
            consecutive_failures: 0,
            next_probe_at: None,
            failed_probes: 0,
            last_delivery_at: None,
            last_failure_at: None,
            last_failure_code: None,
            last_received_at: None,
            created_at: now.into(),
            updated_at: now.into(),
            revoked_at: None,
        }
    }

    #[test]
    fn a_corrupt_link_is_skipped_and_logged_without_its_stored_text() {
        let corrupt = row(VALUE);
        let id = corrupt.id.to_string();
        let capture = baukit_test::TraceCapture::install();
        let links = readable_links(vec![corrupt, row("initiator")]);
        assert_eq!(links.len(), 1);
        let lines = capture.log_lines();
        assert_eq!(lines.len(), 1, "{lines:#?}");
        let line = lines[0].to_string();
        assert!(line.contains(&id), "{line}");
        assert!(line.contains("invalid suite persistence data"), "{line}");
        assert!(!line.contains(VALUE), "{line}");
    }
}
