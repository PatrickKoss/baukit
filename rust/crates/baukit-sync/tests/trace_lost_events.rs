#![cfg(test)]
#![cfg(feature = "trace-validation")]
//! A write SyncPull cannot describe has no line, so the process says so on stderr, without ids.

use std::process::Command;

use baukit_sync::trace::{RevisionWrite, SyncTrace, TracedRow};
use baukit_trace::{SelectedTraceSink, TraceRun};
use uuid::Uuid;

type TestError = Box<dyn std::error::Error>;

const CHILD_ENV: &str = "BAUKIT_SYNC_LOST_EVENTS_CHILD";
const LOST: &str = "baukit-trace lost events after an error: SyncPull";
const OWNER: Uuid = Uuid::from_u128(0x0193_0000_0000_7000_8000_0000_0000_0009);

fn live(id: u128) -> TracedRow {
    TracedRow {
        table: 0,
        id: Uuid::from_u128(id),
        live: true,
    }
}

/// Commits one transaction for each entry of `transactions`, with one revision per inner list.
async fn losses(test: &str, transactions: &[Vec<Vec<TracedRow>>]) -> Result<usize, TestError> {
    if std::env::var_os(CHILD_ENV).is_some() {
        let dir = tempfile::tempdir()?;
        let sink =
            SelectedTraceSink::from_dir(Some(dir.path().as_os_str()), TraceRun::new("lost", 0)?);
        let trace = SyncTrace::from_sink(sink);
        let mut revisions = 1..;
        for transaction in transactions {
            let writes: Vec<RevisionWrite<'_>> = transaction
                .iter()
                .zip(revisions.by_ref())
                .map(|(rows, revision)| RevisionWrite { revision, rows })
                .collect();
            trace.committed_writes(OWNER, &writes).await;
        }
        return Ok(0);
    }
    let output = Command::new(std::env::current_exe()?)
        .args(["--exact", test, "--nocapture", "--test-threads=1"])
        .env(CHILD_ENV, "1")
        .output()?;
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("1 passed"),
        "{output:?}"
    );
    let stderr = String::from_utf8(output.stderr)?;
    assert!(!stderr.contains(&OWNER.to_string()), "{stderr}");
    Ok(stderr.matches(LOST).count())
}

fn expected(count: usize) -> usize {
    if std::env::var_os(CHILD_ENV).is_some() {
        0
    } else {
        count
    }
}

#[tokio::test]
async fn a_write_the_model_has_is_no_loss() -> Result<(), TestError> {
    let writes = [
        vec![vec![live(1)]],
        vec![vec![live(2), live(3)]],
        vec![vec![live(1)], vec![live(2), live(3)], vec![live(1)]],
    ];
    let lost = losses("a_write_the_model_has_is_no_loss", &writes).await?;
    assert_eq!(lost, 0);
    Ok(())
}

/// Two requests of one owner create rows at once, and the higher id commits first.
#[tokio::test]
async fn ids_that_arrive_out_of_order_are_no_loss() -> Result<(), TestError> {
    let writes = [
        vec![vec![live(5)]],
        vec![vec![live(1)]],
        vec![vec![live(3), live(2)]],
    ];
    let lost = losses("ids_that_arrive_out_of_order_are_no_loss", &writes).await?;
    assert_eq!(lost, 0);
    Ok(())
}

#[tokio::test]
async fn a_write_of_three_rows_is_reported() -> Result<(), TestError> {
    let writes = [vec![vec![live(1), live(2), live(3)]]];
    let lost = losses("a_write_of_three_rows_is_reported", &writes).await?;
    assert_eq!(lost, expected(1));
    Ok(())
}

#[tokio::test]
async fn a_transaction_with_one_revision_of_three_rows_is_reported() -> Result<(), TestError> {
    let writes = [vec![vec![live(1)], vec![live(1), live(2), live(3)]]];
    let test = "a_transaction_with_one_revision_of_three_rows_is_reported";
    let lost = losses(test, &writes).await?;
    assert_eq!(lost, expected(1));
    Ok(())
}

#[tokio::test]
async fn an_owner_whose_trace_stops_is_reported_once() -> Result<(), TestError> {
    let writes = [
        vec![vec![live(5)]],
        vec![vec![live(1)]],
        vec![vec![live(1), live(5)]],
        vec![vec![live(6)]],
    ];
    let lost = losses("an_owner_whose_trace_stops_is_reported_once", &writes).await?;
    assert_eq!(lost, expected(1));
    Ok(())
}
