//! Conformance checks for protocols that products run on their own tables.
//!
//! [`lease_conformance`] checks a lease: one worker claims a row, and only the claim that holds the
//! row extends, releases or finishes it. After the deadline another worker may take the row over.
//! The matching TLA+ model is `models/Lease` in the baukit repository. A product names it as
//! `model = "baukit:Lease"` in `models/protocols.toml`.

use std::{fmt, future::Future};

const RACE_ROUNDS: usize = 10;
const WRITES: [Write; 3] = [Write::Extend, Write::Release, Write::Finish];

/// What a store did with a write of a claimed row.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LeaseWrite {
    /// The store changed the row.
    Applied,
    /// The store changed nothing, because the lease no longer allows the write.
    Refused,
    /// The table has no such step, for example no way to extend a lease.
    NotOffered,
}

impl LeaseWrite {
    /// [`Applied`](Self::Applied) when a statement changed at least one row, otherwise
    /// [`Refused`](Self::Refused).
    #[must_use]
    pub const fn from_rows(rows_affected: u64) -> Self {
        if rows_affected == 0 {
            Self::Refused
        } else {
            Self::Applied
        }
    }
}

/// One row of a product's lease table, driven by [`check_lease_conformance`].
///
/// Call the product's own store in every method, with a pool of at least two connections. When the
/// table stores a worker name, use the same name for every claim: the token has to tell claims
/// apart, because a restarted worker keeps its name.
pub trait LeaseStore {
    /// What a claim hands out and later writes present: a token, an attempt number or a generation.
    type Lease;
    /// Product failure. Its message never appears in harness output.
    type Error;

    /// Leaves exactly one row that a claim can take, whatever happened before.
    fn reset(&self) -> impl Future<Output = Result<(), Self::Error>> + Send;

    /// Claims the row. `None` means that no row was free.
    fn claim(&self) -> impl Future<Output = Result<Option<Self::Lease>, Self::Error>> + Send;

    /// Moves the deadline of `lease` further into the future.
    fn extend(
        &self,
        lease: &Self::Lease,
    ) -> impl Future<Output = Result<LeaseWrite, Self::Error>> + Send;

    /// Gives the row back, so that the next claim gets it. For a retry this is the write that
    /// records the failure, with a due time of now.
    fn release(
        &self,
        lease: &Self::Lease,
    ) -> impl Future<Output = Result<LeaseWrite, Self::Error>> + Send;

    /// Ends the work of the row. No later claim gets it.
    fn finish(
        &self,
        lease: &Self::Lease,
    ) -> impl Future<Output = Result<LeaseWrite, Self::Error>> + Send;

    /// Lets the deadline of the current lease pass: moves it into the past, or advances the clock the
    /// store reads. Does nothing when the row has no lease or is gone.
    fn expire(&self) -> impl Future<Output = Result<(), Self::Error>> + Send;
}

/// A write that a claim allows.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Write {
    Extend,
    Release,
    Finish,
}

impl Write {
    const fn name(self) -> &'static str {
        match self {
            Self::Extend => "extend",
            Self::Release => "release",
            Self::Finish => "finish",
        }
    }
}

/// How a lease ended before another claim took the row.
#[derive(Clone, Copy)]
enum End {
    Expired,
    Released,
}

impl End {
    const fn scenario(self) -> &'static str {
        match self {
            Self::Expired => "takeover after expiry",
            Self::Released => "new claim after a release",
        }
    }
}

/// A lease-conformance violation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LeaseConformanceError {
    /// A store method returned an error.
    Store {
        /// The scenario that ran.
        scenario: &'static str,
        /// The method that failed.
        step: &'static str,
    },
    /// The store broke the lease protocol.
    Violation {
        /// The scenario that ran.
        scenario: &'static str,
        /// What the store did and how to fix it.
        problem: String,
    },
}

impl fmt::Display for LeaseConformanceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Store { scenario, step } => {
                write!(formatter, "{scenario}: `{step}` returned an error")
            }
            Self::Violation { scenario, problem } => write!(formatter, "{scenario}: {problem}"),
        }
    }
}

impl std::error::Error for LeaseConformanceError {}

/// Panics with the violation when [`check_lease_conformance`] fails.
pub async fn lease_conformance<S: LeaseStore>(store: &S) {
    if let Err(error) = check_lease_conformance(store).await {
        panic!("lease conformance failed: {error}");
    }
}

/// Runs the lease protocol against one row of a product's table.
///
/// It checks that one claim wins a free or expired row, that a claim which lost the row can no longer
/// write it, that an ended lease cannot be extended, and that a finished row stays finished. A release
/// or finish after the deadline may be applied or refused as long as nobody took the row over.
///
/// # Errors
///
/// Returns the first [`LeaseConformanceError`] found.
pub async fn check_lease_conformance<S: LeaseStore>(
    store: &S,
) -> Result<(), LeaseConformanceError> {
    let mut offered = Vec::new();
    for write in WRITES {
        if live_lease_allows(store, write).await? {
            offered.push(write);
        }
    }
    let can_release = offered.contains(&Write::Release);
    let can_finish = offered.contains(&Write::Finish);
    let can_extend = offered.contains(&Write::Extend);
    if !can_release && !can_finish {
        return Err(violation(
            "live lease",
            "the store offers neither release nor finish, so a lease can only expire".to_owned(),
        ));
    }

    race(store, "race for a free row", false).await?;
    race(store, "race for an expired row", true).await?;
    for &write in &offered {
        late_write_is_refused(store, End::Expired, write).await?;
        if can_release {
            late_write_is_refused(store, End::Released, write).await?;
        }
        if can_finish {
            finished_row_refuses(store, write).await?;
        }
    }
    if can_extend {
        ended_lease_is_not_revived(store, End::Expired).await?;
        if can_release {
            ended_lease_is_not_revived(store, End::Released).await?;
        }
    }
    Ok(())
}

fn violation(scenario: &'static str, problem: String) -> LeaseConformanceError {
    LeaseConformanceError::Violation { scenario, problem }
}

/// The store under test in one scenario.
struct Round<'a, S> {
    store: &'a S,
    scenario: &'static str,
}

impl<'a, S: LeaseStore> Round<'a, S> {
    async fn start(store: &'a S, scenario: &'static str) -> Result<Self, LeaseConformanceError> {
        let round = Self { store, scenario };
        round.done("reset", store.reset().await)?;
        Ok(round)
    }

    fn done<T>(
        &self,
        step: &'static str,
        result: Result<T, S::Error>,
    ) -> Result<T, LeaseConformanceError> {
        result.map_err(|_| LeaseConformanceError::Store {
            scenario: self.scenario,
            step,
        })
    }

    fn violation(&self, problem: String) -> LeaseConformanceError {
        violation(self.scenario, problem)
    }

    async fn claim(&self, row: &str) -> Result<S::Lease, LeaseConformanceError> {
        self.done("claim", self.store.claim().await)?
            .ok_or_else(|| self.violation(format!("claim did not get {row}")))
    }

    async fn no_claim(&self, row: &str) -> Result<(), LeaseConformanceError> {
        match self.done("claim", self.store.claim().await)? {
            None => Ok(()),
            Some(_) => Err(self.violation(format!("claim got {row}"))),
        }
    }

    async fn expire(&self) -> Result<(), LeaseConformanceError> {
        self.done("expire", self.store.expire().await)
    }

    async fn write(
        &self,
        write: Write,
        lease: &S::Lease,
    ) -> Result<LeaseWrite, LeaseConformanceError> {
        let result = match write {
            Write::Extend => self.store.extend(lease).await,
            Write::Release => self.store.release(lease).await,
            Write::Finish => self.store.finish(lease).await,
        };
        self.done(write.name(), result)
    }

    async fn applied(&self, write: Write, lease: &S::Lease) -> Result<(), LeaseConformanceError> {
        match self.write(write, lease).await? {
            LeaseWrite::Applied => Ok(()),
            answer => Err(self.violation(format!(
                "{} of the claim that holds the row returned {answer:?} instead of Applied",
                write.name()
            ))),
        }
    }

    async fn refused(
        &self,
        write: Write,
        lease: &S::Lease,
        applied: &str,
    ) -> Result<(), LeaseConformanceError> {
        let name = write.name();
        match self.write(write, lease).await? {
            LeaseWrite::Refused => Ok(()),
            LeaseWrite::Applied => Err(self.violation(format!("{name} {applied}"))),
            LeaseWrite::NotOffered => Err(self.violation(format!(
                "{name} returned NotOffered, but the store applied it for a live lease"
            ))),
        }
    }

    async fn end(&self, end: End, lease: &S::Lease) -> Result<(), LeaseConformanceError> {
        match end {
            End::Expired => self.expire().await,
            End::Released => self.applied(Write::Release, lease).await,
        }
    }
}

/// Whether the store has `write`. If it does, the holder of a live lease may use it.
async fn live_lease_allows<S: LeaseStore>(
    store: &S,
    write: Write,
) -> Result<bool, LeaseConformanceError> {
    let round = Round::start(store, "live lease").await?;
    let lease = round.claim("the free row").await?;
    round
        .no_claim("a row whose lease is live. Claim only rows whose deadline has passed")
        .await?;
    match round.write(write, &lease).await? {
        LeaseWrite::NotOffered => return Ok(false),
        LeaseWrite::Applied => {}
        LeaseWrite::Refused => {
            return Err(round.violation(format!(
                "{} was refused for the claim that holds the row",
                write.name()
            )));
        }
    }
    match write {
        Write::Extend => {
            round
                .no_claim("the row right after its lease was extended")
                .await?;
        }
        Write::Release => {
            round.claim("the row after its release").await?;
        }
        Write::Finish => finished_row_stays_finished(&round).await?,
    }
    Ok(true)
}

async fn finished_row_stays_finished<S: LeaseStore>(
    round: &Round<'_, S>,
) -> Result<(), LeaseConformanceError> {
    const FINISHED: &str = "a finished row. Leave finished rows out of the claim";
    round.no_claim(FINISHED).await?;
    round.expire().await?;
    round.no_claim(FINISHED).await
}

async fn race<S: LeaseStore>(
    store: &S,
    scenario: &'static str,
    expired: bool,
) -> Result<(), LeaseConformanceError> {
    for _ in 0..RACE_ROUNDS {
        let round = Round::start(store, scenario).await?;
        if expired {
            round.claim("the free row").await?;
            round.expire().await?;
        }
        let (first, second, third, fourth) =
            tokio::join!(store.claim(), store.claim(), store.claim(), store.claim());
        let mut winners = 0;
        for claim in [first, second, third, fourth] {
            winners += usize::from(round.done("claim", claim)?.is_some());
        }
        if winners != 1 {
            return Err(round.violation(format!(
                "{winners} of 4 concurrent claims got the row. Check the deadline in the UPDATE \
                 that sets the lease, or lock the row with FOR UPDATE before it"
            )));
        }
    }
    Ok(())
}

async fn late_write_is_refused<S: LeaseStore>(
    store: &S,
    end: End,
    write: Write,
) -> Result<(), LeaseConformanceError> {
    let round = Round::start(store, end.scenario()).await?;
    let lost = round.claim("the free row").await?;
    round.end(end, &lost).await?;
    let held = round.claim("the row after its lease ended").await?;
    round
        .refused(
            write,
            &lost,
            "was applied for a claim that had lost the row to a newer claim. Compare the token or \
             the attempt number in its WHERE, not only the ID",
        )
        .await?;
    round
        .no_claim("the row of the newer claim after a refused write of the older one")
        .await?;
    round.applied(write, &held).await
}

async fn finished_row_refuses<S: LeaseStore>(
    store: &S,
    write: Write,
) -> Result<(), LeaseConformanceError> {
    let round = Round::start(store, "write after finish").await?;
    let lease = round.claim("the free row").await?;
    round.applied(Write::Finish, &lease).await?;
    round
        .refused(
            write,
            &lease,
            "was applied to a finished row. Clear the token on finish, or check in its WHERE that \
             the row is not finished",
        )
        .await?;
    finished_row_stays_finished(&round).await
}

async fn ended_lease_is_not_revived<S: LeaseStore>(
    store: &S,
    end: End,
) -> Result<(), LeaseConformanceError> {
    let (scenario, applied) = match end {
        End::Expired => (
            "extend after expiry",
            "revived a lease whose deadline had passed. Check in its WHERE that the deadline is \
             still in the future",
        ),
        End::Released => (
            "extend after release",
            "revived a lease that its worker had released. Clear the token on release, or check the \
             deadline in the WHERE of extend",
        ),
    };
    let round = Round::start(store, scenario).await?;
    let lease = round.claim("the free row").await?;
    round.end(end, &lease).await?;
    round.refused(Write::Extend, &lease, applied).await?;
    round
        .claim("the row after a refused extend of its ended lease")
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::{Mutex, MutexGuard};

    use super::*;

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Flaw {
        None,
        ClaimIgnoresDeadline,
        ClaimChecksBeforeItWrites,
        ExtendRevives,
        ReleaseChecksOnlyTheId,
        FinishChecksOnlyTheId,
        ReleaseResetsTheAttempt,
        ReleaseReopensFinishedRow,
        ReleaseFails,
        NoWayToEnd,
    }

    #[derive(Clone, Copy, Default)]
    struct Row {
        attempt: u32,
        live: bool,
        finished: bool,
    }

    struct MemoryRow {
        row: Mutex<Row>,
        flaw: Flaw,
    }

    impl MemoryRow {
        fn new(flaw: Flaw) -> Self {
            Self {
                row: Mutex::default(),
                flaw,
            }
        }

        fn row(&self) -> MutexGuard<'_, Row> {
            self.row.lock().expect("no test panics with the row locked")
        }

        fn owns(&self, row: Row, attempt: u32, checks_only_the_id: Option<Flaw>) -> bool {
            !row.finished && (row.attempt == attempt || checks_only_the_id == Some(self.flaw))
        }
    }

    impl LeaseStore for MemoryRow {
        type Lease = u32;
        type Error = &'static str;

        async fn reset(&self) -> Result<(), Self::Error> {
            *self.row() = Row::default();
            Ok(())
        }

        async fn claim(&self) -> Result<Option<u32>, Self::Error> {
            let free =
                |row: &Row| !row.finished && (!row.live || self.flaw == Flaw::ClaimIgnoresDeadline);
            let seen = *self.row();
            tokio::task::yield_now().await;
            let mut row = self.row();
            let checked = if self.flaw == Flaw::ClaimChecksBeforeItWrites {
                seen
            } else {
                *row
            };
            Ok(free(&checked).then(|| {
                row.live = true;
                row.attempt += 1;
                row.attempt
            }))
        }

        async fn extend(&self, attempt: &u32) -> Result<LeaseWrite, Self::Error> {
            let mut row = self.row();
            if self.owns(*row, *attempt, None) && (row.live || self.flaw == Flaw::ExtendRevives) {
                row.live = true;
                return Ok(LeaseWrite::Applied);
            }
            Ok(LeaseWrite::Refused)
        }

        async fn release(&self, attempt: &u32) -> Result<LeaseWrite, Self::Error> {
            let mut row = self.row();
            match self.flaw {
                Flaw::NoWayToEnd => return Ok(LeaseWrite::NotOffered),
                Flaw::ReleaseFails => return Err("private detail"),
                Flaw::ReleaseReopensFinishedRow if row.attempt == *attempt => {
                    row.finished = false;
                }
                _ => {}
            }
            if !self.owns(*row, *attempt, Some(Flaw::ReleaseChecksOnlyTheId)) {
                return Ok(LeaseWrite::Refused);
            }
            row.live = false;
            if self.flaw == Flaw::ReleaseResetsTheAttempt {
                row.attempt = 0;
            }
            Ok(LeaseWrite::Applied)
        }

        async fn finish(&self, attempt: &u32) -> Result<LeaseWrite, Self::Error> {
            if self.flaw == Flaw::NoWayToEnd {
                return Ok(LeaseWrite::NotOffered);
            }
            let mut row = self.row();
            if !self.owns(*row, *attempt, Some(Flaw::FinishChecksOnlyTheId)) {
                return Ok(LeaseWrite::Refused);
            }
            row.live = false;
            row.finished = true;
            Ok(LeaseWrite::Applied)
        }

        async fn expire(&self) -> Result<(), Self::Error> {
            self.row().live = false;
            Ok(())
        }
    }

    #[tokio::test]
    async fn a_store_that_compares_the_attempt_passes() {
        lease_conformance(&MemoryRow::new(Flaw::None)).await;
    }

    #[tokio::test]
    async fn each_flaw_is_reported_with_its_scenario() {
        let cases = [
            (
                Flaw::ClaimIgnoresDeadline,
                "live lease: claim got a row whose lease is live",
            ),
            (
                Flaw::ClaimChecksBeforeItWrites,
                "race for a free row: 4 of 4 concurrent claims got the row",
            ),
            (
                Flaw::ExtendRevives,
                "extend after expiry: extend revived a lease whose deadline had passed",
            ),
            (
                Flaw::ReleaseChecksOnlyTheId,
                "takeover after expiry: release was applied for a claim that had lost the row",
            ),
            (
                Flaw::FinishChecksOnlyTheId,
                "takeover after expiry: finish was applied for a claim that had lost the row",
            ),
            (
                Flaw::ReleaseResetsTheAttempt,
                "new claim after a release: extend was applied for a claim that had lost the row",
            ),
            (
                Flaw::ReleaseReopensFinishedRow,
                "write after finish: release was applied to a finished row",
            ),
            (
                Flaw::ReleaseFails,
                "live lease: `release` returned an error",
            ),
            (
                Flaw::NoWayToEnd,
                "live lease: the store offers neither release nor finish",
            ),
        ];
        for (flaw, expected) in cases {
            let error = check_lease_conformance(&MemoryRow::new(flaw))
                .await
                .expect_err("a flawed store must fail")
                .to_string();
            assert!(error.starts_with(expected), "{flaw:?}: {error}");
            assert!(!error.contains("private detail"), "{error}");
        }
    }

    #[tokio::test]
    #[should_panic(
        expected = "lease conformance failed: takeover after expiry: release was applied"
    )]
    async fn the_asserting_form_panics_with_the_violation() {
        lease_conformance(&MemoryRow::new(Flaw::ReleaseChecksOnlyTheId)).await;
    }
}
