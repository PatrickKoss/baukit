use std::num::NonZeroU32;

use super::{CaseResult, Clock, PurgeHorizonAdapter, PurgeHorizonPage, drain, step};

const PAGE_LIMIT: NonZeroU32 = NonZeroU32::MIN;
const LIVE_ROWS: usize = 3;
const MAX_PAGES: usize = 100;

/// An owner whose live rows all lie below its purge horizon.
struct Seed<Owner> {
    owner: Owner,
    live: Vec<i64>,
}

async fn seed<Adapter>(
    adapter: &Adapter,
    clock: Clock,
    case: &str,
) -> Result<Seed<Adapter::Owner>, String>
where
    Adapter: PurgeHorizonAdapter,
{
    drain(adapter, clock.everything(), case).await?;
    let owner = step(adapter.create_owner().await, case, "creating an owner")?;
    let mut live = Vec::with_capacity(LIVE_ROWS);
    for _ in 0..LIVE_ROWS {
        live.push(step(
            adapter.write_live_row(&owner).await,
            case,
            "writing a live row",
        )?);
    }
    raise_horizon(adapter, &owner, clock, case).await?;
    Ok(Seed { owner, live })
}

async fn raise_horizon<Adapter>(
    adapter: &Adapter,
    owner: &Adapter::Owner,
    clock: Clock,
    case: &str,
) -> CaseResult
where
    Adapter: PurgeHorizonAdapter,
{
    step(
        adapter.write_tombstone(owner, clock.expired()).await,
        case,
        "writing an expired tombstone",
    )?;
    drain(adapter, clock.cutoff(), case).await
}

async fn page<Adapter>(
    adapter: &Adapter,
    owner: &Adapter::Owner,
    after: Option<&Adapter::Position>,
    case: &str,
) -> Result<PurgeHorizonPage<Adapter::Position>, String>
where
    Adapter: PurgeHorizonAdapter,
{
    step(
        adapter.pull_page(owner, after, PAGE_LIMIT).await,
        case,
        "pulling a page",
    )
}

pub(super) async fn finishes_below_the_horizon<Adapter>(
    adapter: &Adapter,
    clock: Clock,
    violations: &mut Vec<String>,
) -> CaseResult
where
    Adapter: PurgeHorizonAdapter,
{
    const CASE: &str = "full resync over several pages";
    let Seed { owner, live } = seed(adapter, clock, CASE).await?;
    let mut position = None;
    let mut received = Vec::new();
    for _ in 0..MAX_PAGES {
        match page(adapter, &owner, position.as_ref(), CASE).await? {
            PurgeHorizonPage::Page {
                revisions,
                next,
                more,
            } => {
                received.extend(revisions);
                position = Some(next);
                if !more {
                    if live.iter().any(|revision| !received.contains(revision)) {
                        violations.push(format!("{CASE}: the pass omitted a live row"));
                    }
                    return Ok(());
                }
            }
            PurgeHorizonPage::ResyncRequired => {
                violations.push(format!(
                    "{CASE}: a pass that no purge interrupted required resync, so it never finishes"
                ));
                return Ok(());
            }
        }
    }
    violations.push(format!(
        "{CASE}: the pass did not finish within {MAX_PAGES} pages"
    ));
    Ok(())
}

pub(super) async fn restarts_after_a_purge<Adapter>(
    adapter: &Adapter,
    clock: Clock,
    violations: &mut Vec<String>,
) -> CaseResult
where
    Adapter: PurgeHorizonAdapter,
{
    const CASE: &str = "purge between two pages of a full resync";
    let Seed { owner, .. } = seed(adapter, clock, CASE).await?;
    let first = page(adapter, &owner, None, CASE).await?;
    let PurgeHorizonPage::Page {
        next, more: true, ..
    } = first
    else {
        return Err(format!(
            "{CASE}: {LIVE_ROWS} live rows with a limit of {PAGE_LIMIT} left nothing for a second page"
        ));
    };
    raise_horizon(adapter, &owner, clock, CASE).await?;
    if matches!(
        page(adapter, &owner, Some(&next), CASE).await?,
        PurgeHorizonPage::Page { .. }
    ) {
        violations.push(format!(
            "{CASE}: the pass went on after the purge, so a client keeps a deleted row that an earlier page returned"
        ));
    }
    Ok(())
}
