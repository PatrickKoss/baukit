//! Order conformance for [`EntitlementCache`] implementations.

use std::fmt;

use baukit_suite::platform::{EntitlementCache, EntitlementSnapshot, EventContext, PlatformError};

const STORED_REVISION: u64 = 5;
const HUB_REVISION: u64 = 1;
const VALID_UNTIL: i64 = 4_000_000_000;

/// An entitlement-cache contract violation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EntitlementCacheConformanceError {
    /// The scenario that failed.
    pub scenario: &'static str,
    /// What the cache did instead.
    pub detail: String,
}
impl fmt::Display for EntitlementCacheConformanceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.scenario, self.detail)
    }
}
impl std::error::Error for EntitlementCacheConformanceError {}

/// Panics with the violation when [`check_entitlement_cache_conformance`] fails.
pub async fn assert_entitlement_cache_conformance(
    cache: &impl EntitlementCache,
    context: &mut EventContext<'_>,
    subject: &str,
    product_id: &str,
) {
    if let Err(error) =
        check_entitlement_cache_conformance(cache, context, subject, product_id).await
    {
        panic!("entitlement cache conformance failed: {error}");
    }
}

/// Checks which hub answer wins in `store_after` and `store_after_in_context`: an answer replaces
/// the free row its pull began with at any revision, and no late answer replaces a newer row.
///
/// Every scenario forgets `subject` first. `cache` has to create a row for it, so leave out an
/// erasure fence. For a PostgreSQL cache, `context` wraps a connection without an open
/// transaction, because the check reads each write back through `cache`.
///
/// # Errors
///
/// Returns the first [`EntitlementCacheConformanceError`] found.
pub async fn check_entitlement_cache_conformance(
    cache: &impl EntitlementCache,
    context: &mut EventContext<'_>,
    subject: &str,
    product_id: &str,
) -> Result<(), EntitlementCacheConformanceError> {
    let snapshot = |tier: &str, features: &[&str], revision, valid_until| EntitlementSnapshot {
        subject: subject.into(),
        product_id: product_id.into(),
        tier: tier.into(),
        features: features.iter().map(ToString::to_string).collect(),
        revision,
        valid_until,
        grace_until: None,
    };
    let free = snapshot("free", &[], STORED_REVISION, VALID_UNTIL);
    let later_free = snapshot("free", &[], STORED_REVISION, VALID_UNTIL + 1);
    let paid = snapshot("premium", &["conformance"], HUB_REVISION, VALID_UNTIL);
    let newer = snapshot("premium", &["conformance"], HUB_REVISION + 1, VALID_UNTIL);
    let ended = snapshot(
        "premium",
        &["conformance"],
        STORED_REVISION - 1,
        VALID_UNTIL,
    );
    let late_paid = snapshot(
        "premium",
        &["conformance"],
        STORED_REVISION - 1,
        VALID_UNTIL + 1,
    );
    let scenarios = [
        (
            "purchase after a free row with a higher revision",
            &free,
            vec![&paid],
            &paid,
        ),
        (
            "late free answer after a purchase",
            &free,
            vec![&paid, &later_free],
            &paid,
        ),
        (
            "late paid answer after a newer one",
            &free,
            vec![&newer, &paid],
            &newer,
        ),
        (
            "late paid answer after a free one",
            &ended,
            vec![&free, &late_paid],
            &free,
        ),
    ];
    for (scenario, first, answers, expected) in scenarios {
        for in_context in [false, true] {
            let scoped = in_context.then_some(&mut *context);
            kept_after(cache, scoped, first, &answers)
                .await
                .and_then(|kept| expect_row(kept.as_ref(), expected))
                .map_err(|detail| EntitlementCacheConformanceError {
                    scenario,
                    detail: format!(
                        "store_after{}: {detail}",
                        if in_context { "_in_context" } else { "" }
                    ),
                })?;
        }
    }
    Ok(())
}

async fn kept_after(
    cache: &impl EntitlementCache,
    mut context: Option<&mut EventContext<'_>>,
    first: &EntitlementSnapshot,
    answers: &[&EntitlementSnapshot],
) -> Result<Option<EntitlementSnapshot>, String> {
    let storage = |error: PlatformError| format!("the cache failed: {error}");
    let (subject, product_id) = (&first.subject, &first.product_id);
    cache.forget(subject).await.map_err(storage)?;
    cache.store(first).await.map_err(storage)?;
    let seen = cache.retained(subject, product_id).await.map_err(storage)?;
    expect_row(seen.as_ref(), first)?;
    for answer in answers.iter().copied() {
        match context.as_deref_mut() {
            Some(context) => {
                cache
                    .store_after_in_context(seen.as_ref(), answer, context)
                    .await
            }
            None => cache.store_after(seen.as_ref(), answer).await,
        }
        .map_err(storage)?;
    }
    let kept = cache.retained(subject, product_id).await.map_err(storage)?;
    cache.forget(subject).await.map_err(storage)?;
    Ok(kept)
}

fn expect_row(
    row: Option<&EntitlementSnapshot>,
    expected: &EntitlementSnapshot,
) -> Result<(), String> {
    if row == Some(expected) {
        return Ok(());
    }
    Err(format!("the cache holds {row:?}, not {expected:?}"))
}
