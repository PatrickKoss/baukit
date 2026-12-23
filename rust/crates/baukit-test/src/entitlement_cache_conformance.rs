//! Order conformance for [`EntitlementCache`] implementations.

use std::fmt;

use baukit_suite::platform::{
    EntitlementCache, EntitlementSnapshot, EventContext, PlatformError, StoredEntitlement,
};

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
/// and a paid answer that nobody can order leave a row that makes the next read ask the hub. A row
/// that looks like the one of a pull again counts as a newer row.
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
    for in_context in [false, true] {
        let failed = |scenario, detail| EntitlementCacheConformanceError {
            scenario,
            detail: format!(
                "store_after{}: {detail}",
                if in_context { "_in_context" } else { "" }
            ),
        };
        let mut pulls = Pulls {
            cache,
            context: in_context.then_some(&mut *context),
            answers,
        };
        for scenario in scenarios(answers) {
            pulls
                .check(&scenario)
                .await
                .map_err(|detail| failed(scenario.name, detail))?;
        }
        for (name, row, between) in returning_rows(answers) {
            pulls
                .check_returning_row(&row, &between)
                .await
                .map_err(|detail| failed(name, detail))?;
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

/// What happens to the row while a pull holds its answer.
enum Step {
    /// The answer of a pull that begins now.
    Answer(EntitlementSnapshot),
    /// The answer of a pull that began before there was a row.
    LateAnswer(EntitlementSnapshot),
    Store(EntitlementSnapshot),
    Forget,
}

/// The free row that a pull begins with, and steps that end with a row of the same content.
fn returning_rows(answers: Answers<'_>) -> Vec<(&'static str, EntitlementSnapshot, Vec<Step>)> {
    use Step::{Answer, Forget, LateAnswer, Store};
    let row = answers.free(STORED_REVISION, VALID_UNTIL);
    let shorter = answers.free(STORED_REVISION, VALID_UNTIL - 1);
    let paid = answers.paid(STORED_REVISION, VALID_UNTIL);
    let older_paid = answers.paid(HUB_REVISION, VALID_UNTIL);
    let returns = |name, between| (name, row.clone(), between);
    vec![
        returns(
            "the row of the pull returns after a contested row",
            vec![LateAnswer(paid), Answer(row.clone())],
        ),
        returns(
            "the row of the pull returns with a late free answer",
            vec![Answer(shorter.clone()), LateAnswer(row.clone())],
        ),
        returns(
            "the row of the pull returns with the same ticket",
            vec![Answer(shorter), Store(row.clone())],
        ),
        returns(
            "the row of the pull returns after a purchase",
            vec![Answer(older_paid), Answer(row.clone())],
        ),
        returns(
            "the row of the pull returns after forget",
            vec![Forget, Answer(row.clone())],
        ),
        returns(
            "another pull gets the content of the row",
            vec![Answer(row.clone())],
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
        let seen = self.stored().await?;
        expect_row(
            seen.as_ref().map(|seen| &seen.snapshot),
            scenario.first.as_ref(),
        )?;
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
        if first.version == second.version || second.version == third.version {
            return Err(format!(
                "two contested rows have the version {:?}",
                second.version
            ));
        }
        self.store_after(Some(&third), &paid).await?;
        expect_row(self.row().await?.as_ref(), Some(&paid))
    }

    /// The held answer of a pull that began with `row` is paid, and the row after `between` is
    /// newer.
    async fn check_returning_row(
        &mut self,
        row: &EntitlementSnapshot,
        between: &[Step],
    ) -> Result<(), String> {
        self.cache.forget(&row.subject).await.map_err(storage)?;
        self.cache.store(row).await.map_err(storage)?;
        let seen = self.stored().await?;
        for step in between {
            match step {
                Step::Answer(answer) => {
                    let now = self.stored().await?;
                    self.store_after(now.as_ref(), answer).await?;
                }
                Step::LateAnswer(answer) => self.store_after(None, answer).await?,
                Step::Store(snapshot) => self.cache.store(snapshot).await.map_err(storage)?,
                Step::Forget => self.cache.forget(&row.subject).await.map_err(storage)?,
            }
        }
        expect_row(self.row().await?.as_ref(), Some(row))?;
        let held = self.answers.paid(row.revision + 1, VALID_UNTIL);
        self.store_after(seen.as_ref(), &held).await?;
        self.contested_row(held.revision).await.map(|_| ())
    }

    async fn contested_row(&self, revision: u64) -> Result<StoredEntitlement, String> {
        let row = self.stored().await?;
        row.clone()
            .filter(|StoredEntitlement { snapshot, .. }| {
                snapshot.tier == "free"
                    && snapshot.features.is_empty()
                    && snapshot.valid_until < 0
                    && snapshot.grace_until.is_none()
                    && snapshot.revision >= revision
            })
            .ok_or_else(|| {
                format!("the cache holds {row:?}, not a contested row at revision {revision}")
            })
    }

    async fn stored(&self) -> Result<Option<StoredEntitlement>, String> {
        self.cache
            .stored(self.answers.subject, self.answers.product_id)
            .await
            .map_err(storage)
    }

    async fn row(&self) -> Result<Option<EntitlementSnapshot>, String> {
        self.cache
            .retained(self.answers.subject, self.answers.product_id)
            .await
            .map_err(storage)
    }

    async fn store_after(
        &mut self,
        seen: Option<&StoredEntitlement>,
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
