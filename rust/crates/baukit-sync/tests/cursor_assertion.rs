//! A page whose rows sit below the window's cursor trips the
//! `sync.pull.cursor_never_regresses` assertion. It runs in its own test
//! binary because the failure it provokes is process-wide.

use std::num::NonZeroUsize;

use baukit_sync::pull::{PullCursor, PullWindow, merge_pull_page};
use uuid::Uuid;

#[test]
fn a_page_below_the_cursor_reports_a_regressing_cursor() {
    let window = PullWindow {
        hi: 9,
        after: PullCursor::after_revision(6),
        horizon: 0,
    };
    let id = Uuid::nil();
    let stale_rows = vec![(3, id), (4, id)];
    let page = merge_pull_page(
        &window,
        vec![stale_rows],
        NonZeroUsize::MIN.saturating_add(1),
        |&(revision, id)| PullCursor::after_row(revision, id),
    );

    assert_eq!(page.next, PullCursor::after_row(4, id));
    let failures = baukit_test::assertions::failures();
    assert!(
        failures
            .iter()
            .any(|failure| failure.id == "sync.pull.cursor_never_regresses"),
        "expected the cursor assertion to fail, got {failures:?}"
    );
}
