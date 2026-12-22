//! One trace line per model step, shared by the service and the driver.

use baukit_trace::{TraceRecord, TraceSink};
use uuid::Uuid;

const MODEL: &str = "BffSessionFamily";

/// What the browser did with a rotated cookie. Only a test that drives the
/// browser knows it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Browser {
    pub(crate) delivered: bool,
    /// The jar's row after the response.
    pub(crate) cookie: i64,
}

/// `Begin(tab)`: the refresh holds the presented row's lock.
pub(crate) async fn begin<S: TraceSink + Sync>(
    sink: &S,
    tab: &str,
    family: Uuid,
    cookie: i64,
    nrows: i64,
) {
    sink.emit(
        TraceRecord::new(MODEL, tab, "Begin")
            .arg("family", family.to_string())
            .arg("tab", tab)
            .state("cookie", cookie)
            .state("nrows", nrows),
    )
    .await;
}

/// `BackOff(tab)`: another request rotates the head, so the refresh waits without a lock.
pub(crate) async fn back_off<S: TraceSink + Sync>(sink: &S, tab: &str, family: Uuid) {
    of_tab(sink, tab, family, "BackOff").await;
}

/// `LookAgain(tab)`: the refresh that waited holds the presented row's lock again.
pub(crate) async fn look_again<S: TraceSink + Sync>(sink: &S, tab: &str, family: Uuid) {
    of_tab(sink, tab, family, "LookAgain").await;
}

/// `GiveWay(tab)`: a newer cookie was used while the refresh waited.
pub(crate) async fn give_way<S: TraceSink + Sync>(sink: &S, tab: &str, family: Uuid) {
    of_tab(sink, tab, family, "GiveWay").await;
}

async fn of_tab<S: TraceSink + Sync>(sink: &S, tab: &str, family: Uuid, event: &str) {
    sink.emit(
        TraceRecord::new(MODEL, tab, event)
            .arg("family", family.to_string())
            .arg("tab", tab),
    )
    .await;
}

/// `Replay(tab)`: the presented row was rotated.
pub(crate) async fn replay<S: TraceSink + Sync>(
    sink: &S,
    tab: &str,
    family: Uuid,
    access: bool,
    logged_out: bool,
) {
    sink.emit(
        TraceRecord::new(MODEL, tab, "Replay")
            .arg("family", family.to_string())
            .arg("tab", tab)
            .state("access", access)
            .state("loggedOut", logged_out),
    )
    .await;
}

/// `IdpRefresh(tab)`. `idp_cur` is the IdP's live token number, known
/// only to a test that runs the IdP.
pub(crate) async fn idp_refresh<S: TraceSink + Sync>(
    sink: &S,
    tab: &str,
    family: Uuid,
    idp_cur: Option<i64>,
    logged_out: bool,
) {
    match idp_cur {
        Some(idp_cur) => {
            sink.emit(
                TraceRecord::new(MODEL, tab, "IdpRefresh")
                    .arg("family", family.to_string())
                    .arg("tab", tab)
                    .state("idpCur", idp_cur)
                    .state("loggedOut", logged_out),
            )
            .await;
        }
        None => {
            sink.emit(
                TraceRecord::new(MODEL, tab, "IdpRefresh")
                    .arg("family", family.to_string())
                    .arg("tab", tab)
                    .state("loggedOut", logged_out),
            )
            .await;
        }
    }
}

/// `GraceLapse(row)`: row `row`'s grace window passed. Time passing has
/// no tab.
pub(crate) async fn grace_lapse<S: TraceSink + Sync>(sink: &S, family: Uuid, row: i64) {
    sink.emit(
        TraceRecord::new(MODEL, "clock", "GraceLapse")
            .arg("family", family.to_string())
            .arg("row", row),
    )
    .await;
}

/// `RecoverHead(tab)`: the IdP refresh of an unused head. `idp_cur` as in
/// [`idp_refresh`].
pub(crate) async fn recover_head<S: TraceSink + Sync>(
    sink: &S,
    tab: &str,
    family: Uuid,
    idp_cur: Option<i64>,
    logged_out: bool,
) {
    match idp_cur {
        Some(idp_cur) => {
            sink.emit(
                TraceRecord::new(MODEL, tab, "RecoverHead")
                    .arg("family", family.to_string())
                    .arg("tab", tab)
                    .state("idpCur", idp_cur)
                    .state("loggedOut", logged_out),
            )
            .await;
        }
        None => {
            sink.emit(
                TraceRecord::new(MODEL, tab, "RecoverHead")
                    .arg("family", family.to_string())
                    .arg("tab", tab)
                    .state("loggedOut", logged_out),
            )
            .await;
        }
    }
}

/// What a logout did to the rows of the family.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ended {
    Deleted,
    Revoked,
}

/// `Logout(tab)`.
pub(crate) async fn logout<S: TraceSink + Sync>(
    sink: &S,
    tab: &str,
    family: Uuid,
    cookie: i64,
    ended: Ended,
) {
    sink.emit(
        TraceRecord::new(MODEL, tab, "Logout")
            .arg("family", family.to_string())
            .arg("tab", tab)
            .state("cookie", cookie)
            .state("gone", ended == Ended::Deleted)
            .state("revoked", ended == Ended::Revoked),
    )
    .await;
}

/// `SignIn(tab)` with the family's cookie; `revoked` says whether the sign-in ended it.
pub(crate) async fn sign_in<S: TraceSink + Sync>(
    sink: &S,
    tab: &str,
    family: Uuid,
    cookie: i64,
    revoked: bool,
) {
    sink.emit(
        TraceRecord::new(MODEL, tab, "SignIn")
            .arg("family", family.to_string())
            .arg("tab", tab)
            .state("cookie", cookie)
            .state("revoked", revoked),
    )
    .await;
}

/// `Purge`: the maintenance run deleted the family. Only a test that runs the purge and reads
/// the rows back knows which families went.
#[cfg(test)]
pub(crate) async fn purge<S: TraceSink + Sync>(sink: &S, family: Uuid, gone: bool) {
    sink.emit(
        TraceRecord::new(MODEL, "maintenance", "Purge")
            .arg("family", family.to_string())
            .state("gone", gone),
    )
    .await;
}

/// `StoreFailed(tab)`.
pub(crate) async fn store_failed<S: TraceSink + Sync>(sink: &S, tab: &str, family: Uuid) {
    of_tab(sink, tab, family, "StoreFailed").await;
}

/// `StoreAbandoned(tab)`.
pub(crate) async fn store_abandoned<S: TraceSink + Sync>(sink: &S, tab: &str, family: Uuid) {
    of_tab(sink, tab, family, "StoreAbandoned").await;
}

/// `CommitStore(tab, delivered)` with the family's row count afterwards.
pub(crate) async fn commit_store<S: TraceSink + Sync>(
    sink: &S,
    tab: &str,
    family: Uuid,
    nrows: i64,
    browser: Option<Browser>,
) {
    match browser {
        Some(Browser { delivered, cookie }) => {
            sink.emit(
                TraceRecord::new(MODEL, tab, "CommitStore")
                    .arg("family", family.to_string())
                    .arg("tab", tab)
                    .state("cookie", cookie)
                    .state("delivered", delivered)
                    .state("nrows", nrows),
            )
            .await;
        }
        None => {
            sink.emit(
                TraceRecord::new(MODEL, tab, "CommitStore")
                    .arg("family", family.to_string())
                    .arg("tab", tab)
                    .state("nrows", nrows),
            )
            .await;
        }
    }
}
