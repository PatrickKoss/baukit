use baukit_audit::Via;
use baukit_core::clock::Clock;
use sqlx::PgConnection;
use uuid::Uuid;

use super::{Approval, RecheckError, Work, names, recheck_work};
use crate::access::{NeededPermissions, Permission, Touches};

/// Checks inside the write transaction of a job that the credential which started it still allows what
/// the start needed.
///
/// Store [`Caller::via`](crate::access::Caller::via), the id of the account and
/// [`Caller::needed`](crate::access::Caller::needed) in the payload. `needed` is the stored list. The
/// credential is read now, as [`recheck_credential`](super::recheck_credential) describes with its
/// locks, its daily limit and the place in the transaction. So a permission that the user took away
/// since the start refuses the job, also when the list names it.
///
/// # Chosen objects
///
/// The stored list has names only. It does not say to which objects the user limited the credential. Name
/// in `touched` the objects that the job writes to, for every permission that the start needed. Read them
/// from the rows that the job changes, as [`Caller::recheck_objects`](crate::access::Caller::recheck_objects)
/// describes. They are compared with the selection of this moment, not with the one at the start.
///
/// A job that names no object, or leaves out one of the needed permissions, is refused with
/// [`RecheckError::SelectionUnsupported`] when the user limited the credential. Pass an empty list only for
/// a job that such a credential must not run. Every other credential passes with or without objects.
///
/// # Jobs without a stored list
///
/// A job that an older release queued has no list, so `needed` is `None` and `declared` decides. Name
/// there every permission that any route needs to start this kind of job. A credential that lacks one of
/// them is then refused, which can end an old job that was allowed, and never lets one through that
/// was not. A stored list always goes before `declared`.
///
/// An empty list is a mistake of the code that queued the job. It refuses every credential with
/// [`RecheckError::PermissionDenied`].
///
/// ```
/// use baukit_audit::Via;
/// use baukit_auth::{
///     access::{NeededPermissions, Permission, Touches},
///     client_grant::{RecheckError, recheck_started_job},
/// };
/// use baukit_core::clock::SystemClock;
/// use serde::{Deserialize, Serialize};
/// use sqlx::PgConnection;
/// use uuid::Uuid;
///
/// /// `POST /imports` needs the first one, `POST /notes/{id}/copy` the second one.
/// const ANY_START: &[Permission] = &[
///     Permission::new("imports:write").within("notebook"),
///     Permission::new("notes:write").within("notebook"),
/// ];
///
/// #[derive(Deserialize, Serialize)]
/// struct ImportJob {
///     owner_id: Uuid,
///     via: Via,
///     #[serde(default, skip_serializing_if = "Option::is_none")]
///     needed: Option<NeededPermissions>,
/// }
///
/// async fn check(
///     connection: &mut PgConnection,
///     job: &ImportJob,
///     notebooks: &[Uuid],
/// ) -> Result<(), RecheckError> {
///     let (owner_id, via, needed) = (job.owner_id, job.via, job.needed.as_ref());
///     let touched: Vec<_> = ANY_START
///         .iter()
///         .map(|permission| Touches::new(*permission, notebooks))
///         .collect();
///     recheck_started_job(connection, owner_id, via, needed, ANY_START, &touched, &SystemClock).await
/// }
/// ```
///
/// # Errors
///
/// Returns [`RecheckError`] like
/// [`recheck_credential_objects`](super::recheck_credential_objects). End the job as
/// cancelled on every error but [`RecheckError::Database`] and [`RecheckError::LimitReached`].
pub async fn recheck_started_job(
    connection: &mut PgConnection,
    owner_id: Uuid,
    via: Via,
    needed: Option<&NeededPermissions>,
    declared: &[Permission],
    touched: &[Touches<'_>],
    clock: &impl Clock,
) -> Result<(), RecheckError> {
    let needed = needed_at_start(via, needed, declared)?;
    let work = Work {
        needed: &needed,
        touched,
        approval: Approval::Missing,
    };
    recheck_work(connection, owner_id, via, work, clock).await
}

fn needed_at_start<'a>(
    via: Via,
    stored: Option<&'a NeededPermissions>,
    declared: &[Permission],
) -> Result<Vec<&'a str>, RecheckError> {
    let needed: Vec<_> = match stored {
        Some(stored) => stored.iter().collect(),
        None => names(declared),
    };
    if needed.is_empty() && matches!(via, Via::OauthClient(_) | Via::ApiToken(_)) {
        return Err(RecheckError::PermissionDenied);
    }
    Ok(needed)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DECLARED: &[Permission] = &[
        Permission::new("imports:write"),
        Permission::new("notes:write"),
    ];
    const AGENTS: [Via; 2] = [Via::ApiToken(Uuid::nil()), Via::OauthClient(Uuid::nil())];

    fn stored(payload: &str) -> Option<NeededPermissions> {
        serde_json::from_str(payload).expect("payload")
    }

    #[test]
    fn a_stored_list_goes_before_the_declared_one() {
        for (payload, expected) in [
            (r#"["notes:delete"]"#, &["notes:delete"][..]),
            (r#"["notes:write"]"#, &["notes:write"]),
            ("null", &["imports:write", "notes:write"]),
        ] {
            let stored = stored(payload);
            for via in AGENTS {
                let needed = needed_at_start(via, stored.as_ref(), DECLARED).expect("a list");
                assert_eq!(needed, expected);
            }
        }
    }

    #[test]
    fn a_job_that_names_no_permission_is_refused() {
        for (payload, declared) in [("[]", DECLARED), ("null", &[])] {
            let stored = stored(payload);
            for via in AGENTS {
                assert!(matches!(
                    needed_at_start(via, stored.as_ref(), declared),
                    Err(RecheckError::PermissionDenied)
                ));
            }
        }
    }
}
