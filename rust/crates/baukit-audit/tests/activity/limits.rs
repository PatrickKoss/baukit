//! What a caller cannot ask for or write, on the fake. Both adapters share this code.
use baukit_audit::{
    ActivityAction, ActivityDecision, ActivityError, ActivityFilter, ActivityLog as _, Code,
    MAX_ACTIVITY_ACTIONS, MAX_ACTIVITY_PERIOD, MemoryActivityLog, NewActivity, ViaFilter,
};
use baukit_core::pagination::{PageParams, PaginationError};
use jiff::SignedDuration;
use uuid::Uuid;

use super::support::{Note, TestError, account, after, entries, everything, note, start};

struct Raw(&'static str, Option<&'static str>);

impl ActivityAction for Raw {
    fn code(&self) -> &'static str {
        self.0
    }

    fn target_kind(&self) -> Option<&'static str> {
        self.1
    }

    fn merges_repeats(&self) -> bool {
        false
    }
}

fn codes(count: usize) -> Result<Vec<Code>, TestError> {
    (0..count)
        .map(|number| Ok(Code::new(&format!("note.{number}"))?))
        .collect()
}

#[test]
fn a_period_is_positive_and_at_most_three_months() -> Result<(), TestError> {
    let longer = MAX_ACTIVITY_PERIOD + SignedDuration::from_nanos(1);
    ActivityFilter::new(start(), after(MAX_ACTIVITY_PERIOD))?;
    for (from, to) in [
        (start(), start()),
        (after(SignedDuration::from_secs(1)), start()),
        (start(), after(longer)),
    ] {
        assert!(matches!(
            ActivityFilter::new(from, to),
            Err(ActivityError::InvalidInput(_))
        ));
    }
    Ok(())
}

#[test]
fn a_filter_names_at_most_32_actions() -> Result<(), TestError> {
    everything()?.with_actions(codes(MAX_ACTIVITY_ACTIONS)?)?;
    assert!(matches!(
        everything()?.with_actions(codes(MAX_ACTIVITY_ACTIONS + 1)?),
        Err(ActivityError::InvalidInput(_))
    ));
    Ok(())
}

#[tokio::test]
async fn a_page_holds_at_most_200_entries() -> Result<(), TestError> {
    let page = PageParams {
        limit: 201,
        cursor: None,
    };
    let refused = MemoryActivityLog::new()
        .list(account(1), &everything()?, &page)
        .await;
    assert!(matches!(
        refused,
        Err(ActivityError::Page(PaginationError::InvalidLimit))
    ));
    Ok(())
}

#[tokio::test]
async fn a_cursor_belongs_to_one_owner_and_one_filter() -> Result<(), TestError> {
    let log = MemoryActivityLog::new();
    for target in 1..=3 {
        for owner in [account(1), account(2)] {
            log.record(note(owner, Note::Deleted, target), start())
                .await?;
        }
    }
    let filter = everything()?;
    let first = log
        .list(account(1), &filter, &PageParams::new(Some(2), None)?)
        .await?;
    let next = PageParams::new(Some(2), first.next_cursor)?;

    assert_eq!(log.list(account(1), &filter, &next).await?.items.len(), 1);
    let narrower = filter.clone().with_actions(codes(1)?)?;
    let own_session = filter.clone().with_via(ViaFilter::OwnSession);
    for (owner, filter) in [
        (account(2), &filter),
        (account(1), &narrower),
        (account(1), &own_session),
    ] {
        assert!(matches!(
            log.list(owner, filter, &next).await,
            Err(ActivityError::Page(PaginationError::InvalidCursor))
        ));
    }
    Ok(())
}

#[tokio::test]
async fn an_action_that_is_not_a_code_is_refused() -> Result<(), TestError> {
    let log = MemoryActivityLog::new();
    for action in [
        Raw("Shopping list", Some("note")),
        Raw("note.deleted", Some("My notes")),
        Raw("note.deleted", None),
    ] {
        let NewActivity {
            owner,
            actor,
            via,
            target,
            count,
            outcome,
            decision,
            ..
        } = note(account(1), Note::Deleted, 1);
        let activity = NewActivity {
            owner,
            actor,
            via,
            action,
            target,
            count,
            outcome,
            decision,
        };
        assert!(matches!(
            log.record(activity, start()).await,
            Err(ActivityError::InvalidInput(_))
        ));
    }
    Ok(())
}

#[tokio::test]
async fn an_edit_that_the_owner_approved_keeps_an_entry_of_its_own() -> Result<(), TestError> {
    let log = MemoryActivityLog::new();
    let edit = note(account(1), Note::Updated, 7);
    let question = Uuid::from_u128(50);
    let approved = NewActivity {
        decision: Some(ActivityDecision::Approved(question)),
        ..edit
    };
    for (minute, activity) in [(0, edit), (1, approved), (2, approved), (3, edit)] {
        let at = after(SignedDuration::from_mins(minute));
        log.record(activity, at).await?;
    }
    let shown: Vec<_> = entries(&log, account(1))
        .await?
        .iter()
        .map(|entry| (entry.count.get(), entry.decision))
        .collect();
    let decision = approved.decision;
    assert_eq!(shown, [(1, decision), (1, decision), (2, None)]);
    Ok(())
}
