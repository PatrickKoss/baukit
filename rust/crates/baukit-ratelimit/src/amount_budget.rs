use std::{
    future::Future,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use baukit_core::{
    clock::{Clock, SystemClock},
    error_text::error_without_values,
};
use baukit_telemetry::MetricLabel;

use crate::{AmountBudgetStore, RateLimitFailMode};

const UTC_DAY_MS: i64 = 24 * 60 * 60 * 1_000;
const NANOS_PER_MILLI: u128 = 1_000_000;
const MAX_NAMESPACE_LENGTH: usize = 64;

/// Counter for amount-budget decisions, labeled exactly `namespace` and `outcome`.
pub const FIXED_WINDOW_AMOUNT_BUDGET_DECISIONS_TOTAL: &str =
    "fixed_window_amount_budget_decisions_total";

/// Result of consuming or releasing an amount.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AmountBudgetDecision {
    /// Whether the requested operation succeeded.
    pub allowed: bool,
    /// Units left in the current window after the decision.
    pub remaining: u64,
    /// UTC instant when the current window ends.
    pub reset_at: SystemTime,
    /// Window the decision applied to; `None` when the clock is out of range.
    ///
    /// Pass a consume's window to [`AmountBudget::release`] so the units return
    /// to the window they were taken from. The window of a consume that was denied
    /// or that the store did not confirm returns nothing.
    pub window: Option<BudgetWindow>,
}

/// One fixed window, identified by its epoch-aligned index.
///
/// It also records whether the store confirmed the consume that returned it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BudgetWindow {
    index: i64,
    reset_at: SystemTime,
    holds_units: bool,
}

impl BudgetWindow {
    /// Returns the number of whole windows between the Unix epoch and this window.
    #[must_use]
    pub const fn index(self) -> i64 {
        self.index
    }

    /// Returns the UTC instant when this window ends.
    #[must_use]
    pub const fn reset_at(self) -> SystemTime {
        self.reset_at
    }

    const fn without_units(self) -> Self {
        Self {
            holds_units: false,
            ..self
        }
    }
}

/// Port used by callers that consume amount-based budgets.
pub trait AmountBudget: Send + Sync + 'static {
    /// Checks and conditionally consumes `amount` for an opaque subject.
    fn consume(
        &self,
        subject: &str,
        amount: u64,
    ) -> impl Future<Output = AmountBudgetDecision> + Send;

    /// Releases `amount` previously consumed for an opaque subject in `window`.
    ///
    /// `window` is the one returned by the matching [`AmountBudget::consume`].
    /// Releasing into a window that has already ended changes nothing. Neither does
    /// releasing with the window of a denied consume, or of one the store did not
    /// confirm: a budget in fail-open mode allows that consume without knowing
    /// whether the units were taken, and returning them could free units another
    /// caller took.
    fn release(
        &self,
        subject: &str,
        amount: u64,
        window: BudgetWindow,
    ) -> impl Future<Output = AmountBudgetDecision> + Send;
}

/// An epoch-aligned fixed-window definition.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FixedWindow {
    duration_ms: i64,
}

impl FixedWindow {
    /// Returns a UTC calendar-day window that resets at `00:00:00Z`.
    #[must_use]
    pub const fn utc_day() -> Self {
        Self {
            duration_ms: UTC_DAY_MS,
        }
    }

    /// Creates a duration window aligned to the Unix epoch.
    ///
    /// # Errors
    ///
    /// The window works in whole milliseconds; a sub-millisecond remainder is dropped.
    ///
    /// # Errors
    ///
    /// [`FixedWindowError::TooShort`] below one millisecond and
    /// [`FixedWindowError::TooLong`] above `i64::MAX` milliseconds.
    pub fn duration(duration: Duration) -> Result<Self, FixedWindowError> {
        let duration_ms =
            i64::try_from(duration.as_millis()).map_err(|_| FixedWindowError::TooLong)?;
        if duration_ms < 1 {
            return Err(FixedWindowError::TooShort);
        }
        Ok(Self { duration_ms })
    }

    /// Returns the window length.
    #[must_use]
    pub fn length(self) -> Duration {
        Duration::from_millis(self.duration_ms.unsigned_abs())
    }

    fn at(self, now: SystemTime) -> Option<BudgetWindow> {
        let (index, reset_ms) = window_bounds(epoch_millis(now)?, self.duration_ms)?;
        Some(BudgetWindow {
            index,
            reset_at: system_time_from_epoch_millis(reset_ms)?,
            holds_units: true,
        })
    }
}

/// Invalid fixed-window definition.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum FixedWindowError {
    /// Duration windows must last at least one millisecond.
    #[error("fixed-window duration must be at least one millisecond")]
    TooShort,
    /// Duration windows must fit in `i64` milliseconds.
    #[error("fixed-window duration must be at most i64::MAX milliseconds")]
    TooLong,
}

/// Validated options for a fixed-window amount budget.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FixedWindowBudgetOptions {
    namespace: String,
    window: FixedWindow,
    limit: u64,
    fail_mode: RateLimitFailMode,
}

impl FixedWindowBudgetOptions {
    /// Creates options for one configured budget namespace.
    ///
    /// # Errors
    ///
    /// [`FixedWindowBudgetOptionsError::EmptyNamespace`], `NamespaceTooLong` or
    /// `InvalidNamespace` when `namespace` is empty, too long, or has characters outside
    /// ASCII alphanumerics, `_`, `-` and `.`.
    pub fn new(
        namespace: impl Into<String>,
        window: FixedWindow,
        limit: u64,
        fail_mode: RateLimitFailMode,
    ) -> Result<Self, FixedWindowBudgetOptionsError> {
        let namespace = namespace.into();
        if namespace.is_empty() {
            return Err(FixedWindowBudgetOptionsError::EmptyNamespace);
        }
        if namespace.len() > MAX_NAMESPACE_LENGTH {
            return Err(FixedWindowBudgetOptionsError::NamespaceTooLong);
        }
        if !namespace
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
        {
            return Err(FixedWindowBudgetOptionsError::InvalidNamespace);
        }
        Ok(Self {
            namespace,
            window,
            limit,
            fail_mode,
        })
    }

    /// Returns the metric and key namespace.
    #[must_use]
    pub fn namespace(&self) -> &str {
        &self.namespace
    }

    /// Returns the fixed-window definition.
    #[must_use]
    pub const fn window(&self) -> FixedWindow {
        self.window
    }

    /// Returns the maximum units allowed in one window.
    #[must_use]
    pub const fn limit(&self) -> u64 {
        self.limit
    }

    /// Returns the behavior used when the store fails.
    #[must_use]
    pub const fn fail_mode(&self) -> RateLimitFailMode {
        self.fail_mode
    }
}

/// Invalid fixed-window budget options.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum FixedWindowBudgetOptionsError {
    /// A namespace is required for keys and bounded metric labels.
    #[error("amount-budget namespace must not be empty")]
    EmptyNamespace,
    /// Namespace values are capped to keep keys and labels small.
    #[error("amount-budget namespace must be at most 64 bytes")]
    NamespaceTooLong,
    /// Namespace values use a restricted ASCII character set.
    #[error("amount-budget namespace may contain only ASCII letters, digits, `_`, `-`, and `.`")]
    InvalidNamespace,
}

/// Fixed-window amount budget backed by an injected store and clock.
#[derive(Clone, Debug)]
pub struct FixedWindowAmountBudget<S, C = SystemClock> {
    store: S,
    options: FixedWindowBudgetOptions,
    clock: C,
}

impl<S> FixedWindowAmountBudget<S, SystemClock>
where
    S: AmountBudgetStore,
{
    /// Creates a budget that uses the system clock.
    #[must_use]
    pub fn new(store: S, options: FixedWindowBudgetOptions) -> Self {
        Self::with_clock(store, options, SystemClock)
    }
}

impl<S, C> FixedWindowAmountBudget<S, C>
where
    S: AmountBudgetStore,
    C: Clock,
{
    /// Creates a budget with an injected clock.
    #[must_use]
    pub fn with_clock(store: S, options: FixedWindowBudgetOptions, clock: C) -> Self {
        metrics::describe_counter!(
            FIXED_WINDOW_AMOUNT_BUDGET_DECISIONS_TOTAL,
            "Fixed-window amount-budget decisions"
        );
        Self {
            store,
            options,
            clock,
        }
    }

    /// Returns the budget options.
    #[must_use]
    pub const fn options(&self) -> &FixedWindowBudgetOptions {
        &self.options
    }
}

impl<S, C> AmountBudget for FixedWindowAmountBudget<S, C>
where
    S: AmountBudgetStore,
    C: Clock,
{
    async fn consume(&self, subject: &str, amount: u64) -> AmountBudgetDecision {
        let now = SystemTime::try_from(self.clock.now()).ok();
        let Some((now, window)) =
            now.and_then(|now| self.options.window.at(now).map(|window| (now, window)))
        else {
            tracing::warn!(
                namespace = self.options.namespace(),
                "amount-budget clock is outside the supported range"
            );
            return self.after_error(now.unwrap_or(SystemTime::UNIX_EPOCH), None);
        };
        match self
            .store
            .check_and_consume_amount(
                &self.key(subject, window),
                amount,
                self.options.limit,
                now,
                window.reset_at,
            )
            .await
        {
            Ok(decision) => {
                record(
                    self.options.namespace(),
                    if decision.allowed {
                        "allowed"
                    } else {
                        "denied"
                    },
                );
                AmountBudgetDecision {
                    allowed: decision.allowed,
                    remaining: decision.remaining,
                    reset_at: window.reset_at,
                    window: Some(if decision.allowed {
                        window
                    } else {
                        window.without_units()
                    }),
                }
            }
            Err(error) => {
                record(self.options.namespace(), "error");
                tracing::warn!(
                    namespace = self.options.namespace(),
                    error = error_without_values(&error),
                    "amount-budget store decision failed"
                );
                self.after_error(window.reset_at, Some(window.without_units()))
            }
        }
    }

    async fn release(
        &self,
        subject: &str,
        amount: u64,
        window: BudgetWindow,
    ) -> AmountBudgetDecision {
        let Ok(now) = SystemTime::try_from(self.clock.now()) else {
            tracing::warn!(
                namespace = self.options.namespace(),
                "amount-budget clock is outside the supported range"
            );
            return self.after_error(window.reset_at, Some(window));
        };
        if window.reset_at <= now {
            record(self.options.namespace(), "released");
            return AmountBudgetDecision {
                allowed: true,
                remaining: self.options.limit,
                reset_at: window.reset_at,
                window: Some(window),
            };
        }
        let returned = if window.holds_units { amount } else { 0 };
        match self
            .store
            .release_amount(
                &self.key(subject, window),
                returned,
                self.options.limit,
                now,
                window.reset_at,
            )
            .await
        {
            Ok(decision) => {
                record(self.options.namespace(), "released");
                AmountBudgetDecision {
                    allowed: decision.allowed,
                    remaining: decision.remaining,
                    reset_at: window.reset_at,
                    window: Some(window),
                }
            }
            Err(error) => {
                record(self.options.namespace(), "error");
                tracing::warn!(
                    namespace = self.options.namespace(),
                    error = error_without_values(&error),
                    "amount-budget store release failed"
                );
                self.after_error(window.reset_at, Some(window))
            }
        }
    }
}

impl<S, C> FixedWindowAmountBudget<S, C> {
    fn key(&self, subject: &str, window: BudgetWindow) -> String {
        format!(
            "amount-budget:{}:{}:{subject}",
            self.options.namespace, window.index
        )
    }

    fn after_error(
        &self,
        reset_at: SystemTime,
        window: Option<BudgetWindow>,
    ) -> AmountBudgetDecision {
        let allowed = self.options.fail_mode == RateLimitFailMode::Open;
        AmountBudgetDecision {
            allowed,
            remaining: if allowed { self.options.limit } else { 0 },
            reset_at,
            window,
        }
    }
}

/// Returns the index of the window holding `now_ms` and the epoch millisecond it resets at.
fn window_bounds(now_ms: i64, duration_ms: i64) -> Option<(i64, i64)> {
    if duration_ms <= 0 {
        return None;
    }
    let index = now_ms.div_euclid(duration_ms);
    let start_ms = index.checked_mul(duration_ms)?;
    let reset_ms = start_ms.checked_add(duration_ms)?;
    Some((index, reset_ms))
}

/// Milliseconds since the epoch, rounded toward negative infinity.
fn epoch_millis(time: SystemTime) -> Option<i64> {
    match time.duration_since(UNIX_EPOCH) {
        Ok(after) => i64::try_from(after.as_millis()).ok(),
        Err(error) => i64::try_from(error.duration().as_nanos().div_ceil(NANOS_PER_MILLI))
            .ok()
            .and_then(i64::checked_neg),
    }
}

fn system_time_from_epoch_millis(millis: i64) -> Option<SystemTime> {
    let offset = Duration::from_millis(millis.unsigned_abs());
    if millis >= 0 {
        UNIX_EPOCH.checked_add(offset)
    } else {
        UNIX_EPOCH.checked_sub(offset)
    }
}

/// `namespace` comes from the limiter's configuration and `outcome` is a literal at each call site.
fn record(namespace: &str, outcome: &'static str) {
    let namespace = MetricLabel::bounded(namespace.to_owned());
    let outcome = MetricLabel::fixed(outcome);
    metrics::counter!(
        FIXED_WINDOW_AMOUNT_BUDGET_DECISIONS_TOTAL,
        "namespace" => namespace.as_label(),
        "outcome" => outcome.as_label()
    )
    .increment(1);
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use crate::{AmountBudgetStoreDecision, InMemoryRateLimitStore, RateLimitStoreError};

    use super::*;

    #[derive(Clone)]
    struct TestClock(Arc<Mutex<SystemTime>>);

    impl TestClock {
        fn new(now: SystemTime) -> Self {
            Self(Arc::new(Mutex::new(now)))
        }

        fn set(&self, now: SystemTime) {
            *self.0.lock().expect("clock") = now;
        }
    }

    impl Clock for TestClock {
        fn now(&self) -> baukit_core::clock::Timestamp {
            baukit_core::clock::Timestamp::try_from(*self.0.lock().expect("clock"))
                .expect("timestamp")
        }

        fn instant(&self) -> std::time::Instant {
            SystemClock.instant()
        }
    }

    #[tokio::test]
    async fn injected_clock_expires_usage_at_the_duration_boundary() {
        let store = InMemoryRateLimitStore::new(1).expect("store");
        let clock = TestClock::new(UNIX_EPOCH + Duration::from_secs(1_005));
        let options = FixedWindowBudgetOptions::new(
            "uploads",
            FixedWindow::duration(Duration::from_secs(10)).expect("window"),
            10,
            RateLimitFailMode::Closed,
        )
        .expect("options");
        let budget = FixedWindowAmountBudget::with_clock(store, options, clock.clone());

        let first = budget.consume("subject", 10).await;
        assert!(first.allowed);
        assert_eq!(first.remaining, 0);
        assert_eq!(first.reset_at, UNIX_EPOCH + Duration::from_secs(1_010));

        clock.set(UNIX_EPOCH + Duration::from_secs(1_010));
        let next = budget.consume("subject", 1).await;
        assert!(next.allowed);
        assert_eq!(next.remaining, 9);
        assert_eq!(next.reset_at, UNIX_EPOCH + Duration::from_secs(1_020));
    }

    fn uploads_budget(
        clock: TestClock,
    ) -> FixedWindowAmountBudget<InMemoryRateLimitStore, TestClock> {
        let options = FixedWindowBudgetOptions::new(
            "uploads",
            FixedWindow::duration(Duration::from_secs(10)).expect("window"),
            10,
            RateLimitFailMode::Closed,
        )
        .expect("options");
        FixedWindowAmountBudget::with_clock(
            InMemoryRateLimitStore::new(8).expect("store"),
            options,
            clock,
        )
    }

    #[tokio::test]
    async fn release_after_the_boundary_does_not_credit_the_new_window() {
        let clock = TestClock::new(UNIX_EPOCH + Duration::from_secs(1_009));
        let budget = uploads_budget(clock.clone());
        let consumed = budget.consume("subject", 4).await;
        assert!(consumed.allowed);
        let window = consumed.window.expect("window");

        clock.set(UNIX_EPOCH + Duration::from_secs(1_010));
        assert!(budget.consume("subject", 10).await.allowed);
        let released = budget.release("subject", 4, window).await;
        assert!(released.allowed);
        assert_eq!(released.reset_at, UNIX_EPOCH + Duration::from_secs(1_010));

        assert!(!budget.consume("subject", 1).await.allowed);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn options_getters_utc_day_length_and_decision_metrics_are_observed() {
        use metrics_util::debugging::DebuggingRecorder;

        let utc_day = FixedWindow::utc_day();
        assert_eq!(utc_day.length(), Duration::from_secs(86_400));
        let options =
            FixedWindowBudgetOptions::new("uploads", utc_day, 5, RateLimitFailMode::Closed)
                .expect("options");
        assert_eq!(options.namespace(), "uploads");
        assert_eq!(options.limit(), 5);
        assert_eq!(options.window(), utc_day);
        assert_eq!(options.fail_mode(), RateLimitFailMode::Closed);

        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let clock = TestClock::new(UNIX_EPOCH + Duration::from_secs(1_005));
        let budget = FixedWindowAmountBudget::with_clock(
            InMemoryRateLimitStore::new(8).expect("store"),
            options,
            clock,
        );
        assert!(budget.consume("subject", 2).await.allowed);

        let metrics = snapshotter.snapshot().into_vec();
        let metric = metrics
            .iter()
            .find(|(key, _, _, _)| key.key().name() == FIXED_WINDOW_AMOUNT_BUDGET_DECISIONS_TOTAL)
            .expect("amount-budget decision metric");
        let labels = metric
            .0
            .key()
            .labels()
            .map(|label| (label.key(), label.value()))
            .collect::<std::collections::BTreeMap<_, _>>();
        assert_eq!(labels.get("namespace"), Some(&"uploads"));
        assert_eq!(labels.get("outcome"), Some(&"allowed"));
    }

    #[tokio::test]
    async fn release_within_the_window_returns_units() {
        let clock = TestClock::new(UNIX_EPOCH + Duration::from_secs(1_005));
        let budget = uploads_budget(clock);
        let consumed = budget.consume("subject", 10).await;
        let released = budget
            .release("subject", 6, consumed.window.expect("window"))
            .await;
        assert!(released.allowed);
        assert_eq!(released.remaining, 6);
        assert!(budget.consume("subject", 6).await.allowed);
    }

    mod properties {
        use proptest::prelude::*;

        use super::*;

        const WINDOW_SECS: u64 = 10;
        const LIMIT: u64 = 10;

        proptest! {
            /// P-02: consumes and releases across window boundaries never admit more
            /// than the limit within one window. Each release returns a consume of the
            /// same subject, possibly after the window ended.
            /// Guards: baukit_ratelimit::amount_budget::FixedWindowAmountBudget::consume
            /// Mutant: crates/baukit-ratelimit/src/amount_budget.rs: `self.options.limit,` -> `self.options.limit + 1,`
            #[test]
            fn windows_never_over_admit(
                ops in prop::collection::vec((0_u64..4, 1_u64..6, any::<bool>()), 1..80),
            ) {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .build()
                    .expect("runtime");
                let start = 1_000_u64;
                let clock = TestClock::new(UNIX_EPOCH + Duration::from_secs(start));
                let budget = uploads_budget(clock.clone());
                let mut now = start;
                let mut held: Vec<(u64, BudgetWindow)> = Vec::new();
                let mut net: std::collections::BTreeMap<i64, i128> = Default::default();
                for (step, amount, release) in ops {
                    now += step;
                    clock.set(UNIX_EPOCH + Duration::from_secs(now));
                    if release {
                        if let Some((amount, window)) = held.pop() {
                            runtime.block_on(budget.release("subject", amount, window));
                            if window.reset_at() > UNIX_EPOCH + Duration::from_secs(now) {
                                *net.entry(window.index()).or_default() -= i128::from(amount);
                            }
                        }
                        continue;
                    }
                    let decision = runtime.block_on(budget.consume("subject", amount));
                    if decision.allowed {
                        let window = decision.window.expect("window");
                        held.push((amount, window));
                        let used = net.entry(window.index()).or_default();
                        *used += i128::from(amount);
                        prop_assert!(*used <= i128::from(LIMIT));
                        prop_assert_eq!(u64::try_from(window.index()).expect("index"), now / WINDOW_SECS);
                    }
                }
            }
        }
    }

    mod outage_properties {
        use proptest::prelude::*;

        use super::*;

        const LIMIT: u64 = 10;

        #[derive(Clone, Copy, Debug, Default)]
        enum Reply {
            #[default]
            Sent,
            /// The store fails before it does anything.
            Refused,
            /// The store does the work, and its reply is lost.
            Lost,
        }

        fn reply() -> impl Strategy<Value = Reply> {
            prop_oneof![3 => Just(Reply::Sent), 1 => Just(Reply::Refused), 1 => Just(Reply::Lost)]
        }

        #[derive(Clone)]
        struct FlakyStore {
            inner: InMemoryRateLimitStore,
            next: Arc<Mutex<Reply>>,
        }

        impl FlakyStore {
            fn plan(&self, reply: Reply) {
                *self.next.lock().expect("plan") = reply;
            }

            async fn answer<T>(
                &self,
                work: impl Future<Output = Result<T, RateLimitStoreError>> + Send,
            ) -> Result<T, RateLimitStoreError> {
                let reply = std::mem::take(&mut *self.next.lock().expect("plan"));
                let unavailable = || RateLimitStoreError::unavailable("fixture unavailable");
                if matches!(reply, Reply::Refused) {
                    return Err(unavailable());
                }
                let answer = work.await?;
                if matches!(reply, Reply::Lost) {
                    return Err(unavailable());
                }
                Ok(answer)
            }
        }

        impl AmountBudgetStore for FlakyStore {
            async fn check_and_consume_amount(
                &self,
                key: &str,
                amount: u64,
                limit: u64,
                now: SystemTime,
                reset_at: SystemTime,
            ) -> Result<AmountBudgetStoreDecision, RateLimitStoreError> {
                self.answer(
                    self.inner
                        .check_and_consume_amount(key, amount, limit, now, reset_at),
                )
                .await
            }

            async fn release_amount(
                &self,
                key: &str,
                amount: u64,
                limit: u64,
                now: SystemTime,
                reset_at: SystemTime,
            ) -> Result<AmountBudgetStoreDecision, RateLimitStoreError> {
                self.answer(self.inner.release_amount(key, amount, limit, now, reset_at))
                    .await
            }
        }

        proptest! {
            /// Whatever the store fails at, a release returns only units its own
            /// consume was told it took. Units of a consume whose reply was lost stay
            /// used until the window ends.
            #[test]
            fn a_release_never_returns_units_of_another_consume(
                ops in prop::collection::vec(
                    (1_u64..6, any::<Option<prop::sample::Index>>(), reply()),
                    1..60,
                ),
            ) {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .build()
                    .expect("runtime");
                let store = FlakyStore {
                    inner: InMemoryRateLimitStore::new(8).expect("store"),
                    next: Arc::default(),
                };
                let budget = FixedWindowAmountBudget::with_clock(
                    store.clone(),
                    FixedWindowBudgetOptions::new(
                        "uploads",
                        FixedWindow::utc_day(),
                        LIMIT,
                        RateLimitFailMode::Open,
                    )
                    .expect("options"),
                    TestClock::new(UNIX_EPOCH + Duration::from_secs(1_000)),
                );
                let mut used = 0;
                let mut held: Vec<(u64, u64, BudgetWindow)> = Vec::new();
                for (amount, release, reply) in ops {
                    store.plan(reply);
                    match release {
                        Some(pick) if !held.is_empty() => {
                            let (amount, taken, window) = held.swap_remove(pick.index(held.len()));
                            runtime.block_on(budget.release("subject", amount, window));
                            if !matches!(reply, Reply::Refused) {
                                used -= taken;
                            }
                        }
                        _ => {
                            let fits = used + amount <= LIMIT && !matches!(reply, Reply::Refused);
                            let decision = runtime.block_on(budget.consume("subject", amount));
                            let told = fits && !matches!(reply, Reply::Lost);
                            used += if fits { amount } else { 0 };
                            held.push((
                                amount,
                                if told { amount } else { 0 },
                                decision.window.expect("window"),
                            ));
                        }
                    }
                    store.plan(Reply::Sent);
                    let left = runtime.block_on(budget.consume("subject", 0)).remaining;
                    prop_assert_eq!(left, LIMIT - used);
                }
            }
        }
    }

    #[test]
    fn utc_day_resets_at_the_next_midnight() {
        let before_midnight = UNIX_EPOCH + Duration::from_secs(1_788_393_599);
        let midnight = UNIX_EPOCH + Duration::from_secs(1_788_393_600);
        let window = FixedWindow::utc_day().at(before_midnight).expect("window");
        assert_eq!(window.reset_at, midnight);

        let next = FixedWindow::utc_day().at(midnight).expect("window");
        assert_eq!(
            next.reset_at,
            midnight + Duration::from_millis(UTC_DAY_MS.unsigned_abs())
        );
    }

    #[tokio::test]
    async fn store_error_obeys_open_and_closed_modes() {
        let now = UNIX_EPOCH + Duration::from_secs(1_005);
        let clock = TestClock::new(now);
        let window = FixedWindow::duration(Duration::from_secs(10)).expect("window");
        let window_at_1005 = window.at(now).expect("window");
        let open = FixedWindowAmountBudget::with_clock(
            FailingStore,
            FixedWindowBudgetOptions::new("open", window, 10, RateLimitFailMode::Open)
                .expect("options"),
            clock.clone(),
        );
        let closed = FixedWindowAmountBudget::with_clock(
            FailingStore,
            FixedWindowBudgetOptions::new("closed", window, 10, RateLimitFailMode::Closed)
                .expect("options"),
            clock,
        );

        assert_eq!(
            open.consume("subject", 4).await,
            AmountBudgetDecision {
                allowed: true,
                remaining: 10,
                reset_at: UNIX_EPOCH + Duration::from_secs(1_010),
                window: Some(window_at_1005.without_units()),
            }
        );
        assert_eq!(
            closed.consume("subject", 4).await,
            AmountBudgetDecision {
                allowed: false,
                remaining: 0,
                reset_at: UNIX_EPOCH + Duration::from_secs(1_010),
                window: Some(window_at_1005.without_units()),
            }
        );
        assert_eq!(
            open.release("subject", 4, window_at_1005).await,
            AmountBudgetDecision {
                allowed: true,
                remaining: 10,
                reset_at: UNIX_EPOCH + Duration::from_secs(1_010),
                window: Some(window_at_1005),
            }
        );
        assert_eq!(
            closed.release("subject", 4, window_at_1005).await,
            AmountBudgetDecision {
                allowed: false,
                remaining: 0,
                reset_at: UNIX_EPOCH + Duration::from_secs(1_010),
                window: Some(window_at_1005),
            }
        );
    }

    #[test]
    fn rejects_sub_millisecond_and_unrepresentable_durations() {
        assert_eq!(
            FixedWindow::duration(Duration::from_micros(999)),
            Err(FixedWindowError::TooShort)
        );
        assert_eq!(
            FixedWindow::duration(Duration::MAX),
            Err(FixedWindowError::TooLong)
        );
        assert!(FixedWindow::duration(Duration::from_millis(1)).is_ok());
    }

    #[test]
    fn pre_epoch_instants_fall_in_the_window_before_zero() {
        let window = FixedWindow::duration(Duration::from_secs(10)).expect("window");
        let before = UNIX_EPOCH - Duration::from_micros(500);
        let selected = window.at(before).expect("window");
        assert_eq!(selected.index(), -1);
        assert_eq!(selected.reset_at(), UNIX_EPOCH);
    }

    #[test]
    fn unrepresentable_window_start_is_rejected() {
        assert_eq!(window_bounds(i64::MIN, i64::MAX), None);
        assert_eq!(window_bounds(i64::MIN, 1), Some((i64::MIN, i64::MIN + 1)));
    }

    mod window_properties {
        use proptest::prelude::*;

        use super::*;

        proptest! {
            /// K-12's assertions, sampled over the full `i64` range.
            /// Guards: baukit_ratelimit::amount_budget::window_bounds
            /// Mutant: crates/baukit-ratelimit/src/amount_budget.rs: `now_ms.div_euclid(duration_ms)` -> `now_ms / duration_ms`
            #[test]
            fn window_bounds_contain_now(now in any::<i64>(), duration in 1..=i64::MAX) {
                if let Some((index, reset)) = window_bounds(now, duration) {
                    prop_assert!(reset - duration <= now);
                    prop_assert!(now < reset);
                    prop_assert_eq!(index.checked_mul(duration), Some(reset - duration));
                } else {
                    let start = now.div_euclid(duration).checked_mul(duration);
                    prop_assert!(start.and_then(|start| start.checked_add(duration)).is_none());
                }
            }
        }
    }

    #[test]
    fn rejects_zero_duration_and_unbounded_namespace_values() {
        assert_eq!(
            FixedWindow::duration(Duration::ZERO),
            Err(FixedWindowError::TooShort)
        );
        assert_eq!(
            FixedWindowBudgetOptions::new(
                "subject:value",
                FixedWindow::utc_day(),
                10,
                RateLimitFailMode::Open,
            ),
            Err(FixedWindowBudgetOptionsError::InvalidNamespace)
        );
    }

    #[derive(Clone, Copy)]
    struct FailingStore;

    impl AmountBudgetStore for FailingStore {
        async fn check_and_consume_amount(
            &self,
            _key: &str,
            _amount: u64,
            _limit: u64,
            _now: SystemTime,
            _reset_at: SystemTime,
        ) -> Result<AmountBudgetStoreDecision, RateLimitStoreError> {
            Err(RateLimitStoreError::unavailable("fixture unavailable"))
        }

        async fn release_amount(
            &self,
            _key: &str,
            _amount: u64,
            _limit: u64,
            _now: SystemTime,
            _reset_at: SystemTime,
        ) -> Result<AmountBudgetStoreDecision, RateLimitStoreError> {
            Err(RateLimitStoreError::unavailable("fixture unavailable"))
        }
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    /// K-12: the selected window contains `now`: `reset - duration <= now < reset`,
    /// and no arithmetic overflows. Proved on the millisecond kernel behind
    /// `FixedWindow::at`; the `SystemTime` conversion around it is not modelled.
    /// Bounds: `now` is an `i16` and `duration` is `u8 + 1`, both widened to `i64`.
    /// Full `i64` and `i32`/`u16 + 1` each exceeded 10 minutes in CBMC. The proptest
    /// `window_properties::window_bounds_contain_now` samples all of `i64`. No loops.
    /// Guards: baukit_ratelimit::amount_budget::window_bounds
    /// Mutant: crates/baukit-ratelimit/src/amount_budget.rs: `now_ms.div_euclid(duration_ms)` -> `now_ms / duration_ms`
    #[kani::proof]
    fn window_bounds_contain_now() {
        let now = i64::from(kani::any::<i16>());
        let duration = i64::from(kani::any::<u8>()) + 1;
        let Some((index, reset)) = window_bounds(now, duration) else {
            return;
        };
        assert!(reset - duration <= now);
        assert!(now < reset);
        assert!(index * duration == reset - duration);
        kani::cover!(now < 0);
    }
}
