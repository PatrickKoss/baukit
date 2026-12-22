//! Order conformance for [`EntitlementCache`] implementations.

use std::fmt;

use baukit_suite::platform::{EntitlementCache, EntitlementSnapshot, EventContext, PlatformError};

const STORED_REVISION: u64 = 5;
const HUB_REVISION: u64 = 1;
const NO_REVISION: u64 = 0;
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
/// the free row its pull began with at any revision, no late answer replaces a newer row, and a free
/// and a paid answer that nobody can order leave a row that makes the next read ask the hub.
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
    let answers = Answers {
        subject,
        product_id,
    };
    for scenario in scenarios(answers) {
        for in_context in [false, true] {
            let mut pulls = Pulls {
                cache,
                context: in_context.then_some(&mut *context),
                answers,
            };
            pulls
                .check(&scenario)
                .await
                .map_err(|detail| EntitlementCacheConformanceError {
                    scenario: scenario.name,
                    detail: format!(
                        "store_after{}: {detail}",
                        if in_context { "_in_context" } else { "" }
                    ),
                })?;
        }
    }
    cache
        .forget(subject)
        .await
        .map_err(|error| EntitlementCacheConformanceError {
            scenario: "forget",
            detail: storage(error),
        })
}

#[derive(Clone, Copy)]
struct Answers<'a> {
    subject: &'a str,
    product_id: &'a str,
}
impl Answers<'_> {
    fn snapshot(
        self,
        tier: &str,
        features: &[&str],
        revision: u64,
        valid_until: i64,
    ) -> EntitlementSnapshot {
        EntitlementSnapshot {
            subject: self.subject.into(),
            product_id: self.product_id.into(),
            tier: tier.into(),
            features: features.iter().map(ToString::to_string).collect(),
            revision,
            valid_until,
            grace_until: None,
        }
    }
    fn paid(self, revision: u64, valid_until: i64) -> EntitlementSnapshot {
        self.snapshot("premium", &["conformance"], revision, valid_until)
    }
    fn free(self, revision: u64, valid_until: i64) -> EntitlementSnapshot {
        self.snapshot("free", &[], revision, valid_until)
    }
}

enum Expected {
    Row(EntitlementSnapshot),
    /// Free, expired for every clock, and at least at this revision.
    Contested(u64),
}

/// Pulls that all began with the row `first`, or without one, and store in the order of `answers`.
struct Scenario {
    name: &'static str,
    first: Option<EntitlementSnapshot>,
    answers: Vec<EntitlementSnapshot>,
    expected: Expected,
}

fn scenarios(answers: Answers<'_>) -> Vec<Scenario> {
    let paid = |revision| answers.paid(revision, VALID_UNTIL);
    let free = |revision| answers.free(revision, VALID_UNTIL);
    let later_paid = answers.paid(STORED_REVISION - 1, VALID_UNTIL + 1);
    let later_free = answers.free(STORED_REVISION, VALID_UNTIL + 1);
    let scenario = |name, first, answers, expected| Scenario {
        name,
        first,
        answers,
        expected,
    };
    vec![
        scenario(
            "purchase after a free row with a higher revision",
            Some(free(STORED_REVISION)),
            vec![paid(HUB_REVISION)],
            Expected::Row(paid(HUB_REVISION)),
        ),
        scenario(
            "late free answer after a purchase",
            Some(free(STORED_REVISION)),
            vec![paid(HUB_REVISION), later_free.clone()],
            Expected::Contested(STORED_REVISION),
        ),
        scenario(
            "late paid answer after a newer one",
            Some(free(STORED_REVISION)),
            vec![paid(HUB_REVISION + 1), paid(HUB_REVISION)],
            Expected::Row(paid(HUB_REVISION + 1)),
        ),
        scenario(
            "late paid answer after a free one",
            Some(paid(STORED_REVISION - 1)),
            vec![free(STORED_REVISION), later_paid],
            Expected::Contested(STORED_REVISION),
        ),
        scenario(
            "paid answer after a free one, both without a row",
            None,
            vec![free(NO_REVISION), paid(HUB_REVISION)],
            Expected::Contested(HUB_REVISION),
        ),
        scenario(
            "free answer after a paid one, both without a row",
            None,
            vec![paid(HUB_REVISION), free(NO_REVISION)],
            Expected::Contested(HUB_REVISION),
        ),
        scenario(
            "two equal free answers without a row",
            None,
            vec![free(NO_REVISION), free(NO_REVISION)],
            Expected::Contested(NO_REVISION),
        ),
        scenario(
            "two free answers without a row",
            None,
            vec![free(STORED_REVISION), later_free.clone()],
            Expected::Row(later_free),
        ),
        scenario(
            "two paid answers without a row",
            None,
            vec![paid(HUB_REVISION + 1), paid(HUB_REVISION)],
            Expected::Row(paid(HUB_REVISION + 1)),
        ),
    ]
}

struct Pulls<'a, 'c, C> {
    cache: &'a C,
    context: Option<&'a mut EventContext<'c>>,
    answers: Answers<'a>,
}
impl<C: EntitlementCache> Pulls<'_, '_, C> {
    async fn check(&mut self, scenario: &Scenario) -> Result<(), String> {
        self.cache
            .forget(self.answers.subject)
            .await
            .map_err(storage)?;
        if let Some(first) = &scenario.first {
            self.cache.store(first).await.map_err(storage)?;
        }
        let seen = self.row().await?;
        expect_row(seen.as_ref(), scenario.first.as_ref())?;
        for answer in &scenario.answers {
            self.store_after(seen.as_ref(), answer).await?;
        }
        match &scenario.expected {
            Expected::Row(expected) => expect_row(self.row().await?.as_ref(), Some(expected)),
            Expected::Contested(revision) => self.check_contested(*revision).await,
        }
    }

    /// A pull that began with a contested row decides it, unless another one was stored since.
    async fn check_contested(&mut self, revision: u64) -> Result<(), String> {
        let first = self.contested_row(revision).await?;
        let paid = self.answers.paid(HUB_REVISION, VALID_UNTIL);
        self.store_after(None, &paid).await?;
        let second = self.contested_row(revision).await?;
        self.store_after(Some(&first), &paid).await?;
        let third = self.contested_row(revision).await?;
        if first == second || second == third {
            return Err(format!("two contested rows are equal: {second:?}"));
        }
        self.store_after(Some(&third), &paid).await?;
        expect_row(self.row().await?.as_ref(), Some(&paid))
    }

    async fn contested_row(&self, revision: u64) -> Result<EntitlementSnapshot, String> {
        let row = self.row().await?;
        row.clone()
            .filter(|row| {
                row.tier == "free"
                    && row.features.is_empty()
                    && row.valid_until < 0
                    && row.grace_until.is_none()
                    && row.revision >= revision
            })
            .ok_or_else(|| {
                format!("the cache holds {row:?}, not a contested row at revision {revision}")
            })
    }

    async fn row(&self) -> Result<Option<EntitlementSnapshot>, String> {
        self.cache
            .retained(self.answers.subject, self.answers.product_id)
            .await
            .map_err(storage)
    }

    async fn store_after(
        &mut self,
        seen: Option<&EntitlementSnapshot>,
        answer: &EntitlementSnapshot,
    ) -> Result<(), String> {
        match self.context.as_deref_mut() {
            Some(context) => {
                self.cache
                    .store_after_in_context(seen, answer, context)
                    .await
            }
            None => self.cache.store_after(seen, answer).await,
        }
        .map_err(storage)
    }
}

fn storage(error: PlatformError) -> String {
    format!("the cache failed: {error}")
}

fn expect_row(
    row: Option<&EntitlementSnapshot>,
    expected: Option<&EntitlementSnapshot>,
) -> Result<(), String> {
    if row == expected {
        return Ok(());
    }
    Err(format!("the cache holds {row:?}, not {expected:?}"))
}
