use jiff::{SignedDuration, Timestamp};

use super::{CaseResult, Clock, PurgeHorizonAdapter, PurgeHorizonPull, drain, pull, step};

const CLOCK_ERROR: SignedDuration = SignedDuration::from_hours(24 * 90);

/// An owner whose client stands at `cursor`, just before a pushed deletion.
struct Pushed<Owner> {
    owner: Owner,
    cursor: i64,
    tombstone: i64,
}

async fn push<Adapter>(
    adapter: &Adapter,
    client_time: Timestamp,
    case: &str,
) -> Result<Pushed<Adapter::Owner>, String>
where
    Adapter: PurgeHorizonAdapter,
{
    let owner = step(adapter.create_owner().await, case, "creating an owner")?;
    let cursor = step(
        adapter.write_live_row(&owner).await,
        case,
        "writing a live row",
    )?;
    let tombstone = step(
        adapter.push_deletion(&owner, client_time).await,
        case,
        "pushing a deletion",
    )?;
    Ok(Pushed {
        owner,
        cursor,
        tombstone,
    })
}

async fn is_pullable<Adapter>(
    adapter: &Adapter,
    pushed: &Pushed<Adapter::Owner>,
    case: &str,
) -> Result<bool, String>
where
    Adapter: PurgeHorizonAdapter,
{
    Ok(
        match pull(adapter, &pushed.owner, pushed.cursor, case).await? {
            PurgeHorizonPull::Page { revisions } => revisions.contains(&pushed.tombstone),
            PurgeHorizonPull::ResyncRequired { .. } => false,
        },
    )
}

pub(super) async fn does_not_decide_the_purge<Adapter>(
    adapter: &Adapter,
    clock: Clock,
    violations: &mut Vec<String>,
) -> CaseResult
where
    Adapter: PurgeHorizonAdapter,
{
    const CASE: &str = "client clock";
    drain(adapter, clock.everything(), CASE).await?;
    let behind = push(adapter, clock.now - CLOCK_ERROR, CASE).await?;
    let ahead = push(adapter, clock.now + CLOCK_ERROR, CASE).await?;

    drain(adapter, clock.cutoff(), CASE).await?;
    if !is_pullable(adapter, &behind, CASE).await? {
        violations.push(format!(
            "{CASE}: a deletion that just arrived from a client 90 days behind was purged at once"
        ));
    }
    if !is_pullable(adapter, &ahead, CASE).await? {
        violations.push(format!(
            "{CASE}: a deletion that just arrived from a client 90 days ahead was purged at once"
        ));
    }

    drain(adapter, clock.everything(), CASE).await?;
    if is_pullable(adapter, &behind, CASE).await? {
        violations.push(format!(
            "{CASE}: an expired deletion from a client 90 days behind was not purged"
        ));
    }
    if is_pullable(adapter, &ahead, CASE).await? {
        violations.push(format!(
            "{CASE}: an expired deletion from a client 90 days ahead was not purged"
        ));
    }
    Ok(())
}
