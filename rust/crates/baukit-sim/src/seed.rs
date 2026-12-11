use std::fmt;

/// Runs exactly this seed: `BAUKIT_SIM_SEED=<n>`.
pub const SEED_ENV: &str = "BAUKIT_SIM_SEED";

/// Runs this many seeds from the first one: `BAUKIT_SIM_SEEDS=<count>`.
pub const SEEDS_ENV: &str = "BAUKIT_SIM_SEEDS";

const FIRST_SEED: u64 = 1;

/// The seeds one test runs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SeedPlan {
    first: u64,
    count: u64,
}

/// An environment variable that does not hold a seed or a count.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SeedPlanError {
    variable: &'static str,
    value: String,
}

impl fmt::Display for SeedPlanError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{}={:?} is not an unsigned 64-bit number",
            self.variable, self.value
        )
    }
}

impl std::error::Error for SeedPlanError {}

impl SeedPlan {
    /// Seeds `first..first + count`.
    #[must_use]
    pub const fn range(first: u64, count: u64) -> Self {
        Self { first, count }
    }

    /// Only `seed`.
    #[must_use]
    pub const fn single(seed: u64) -> Self {
        Self::range(seed, 1)
    }

    /// [`SEED_ENV`] when set, else [`SEEDS_ENV`] seeds, else `default_count` seeds, from seed 1.
    ///
    /// # Errors
    /// Returns [`SeedPlanError`] when either variable is set to something other than a number.
    pub fn from_env(default_count: u64) -> Result<Self, SeedPlanError> {
        Self::from_lookup(default_count, |name| std::env::var(name).ok())
    }

    /// [`Self::from_env`] with the variables read through `lookup`.
    ///
    /// # Errors
    /// Returns [`SeedPlanError`] when either variable is set to something other than a number.
    pub fn from_lookup(
        default_count: u64,
        lookup: impl Fn(&str) -> Option<String>,
    ) -> Result<Self, SeedPlanError> {
        if let Some(seed) = parse(SEED_ENV, lookup(SEED_ENV))? {
            return Ok(Self::single(seed));
        }
        let count = parse(SEEDS_ENV, lookup(SEEDS_ENV))?.unwrap_or(default_count);
        Ok(Self::range(FIRST_SEED, count))
    }

    /// Every seed of the plan, in order.
    pub fn seeds(&self) -> impl Iterator<Item = u64> + use<> {
        let first = self.first;
        (0..self.count).map_while(move |offset| first.checked_add(offset))
    }
}

fn parse(variable: &'static str, value: Option<String>) -> Result<Option<u64>, SeedPlanError> {
    let Some(value) = value.filter(|value| !value.trim().is_empty()) else {
        return Ok(None);
    };
    value
        .trim()
        .parse()
        .map(Some)
        .map_err(|_| SeedPlanError { variable, value })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(seed: Option<&str>, seeds: Option<&str>) -> Result<SeedPlan, SeedPlanError> {
        SeedPlan::from_lookup(200, |name| match name {
            SEED_ENV => seed.map(str::to_owned),
            SEEDS_ENV => seeds.map(str::to_owned),
            _ => None,
        })
    }

    #[test]
    fn one_seed_wins_over_a_count() {
        let plan = plan(Some("42"), Some("9")).map(|plan| plan.seeds().collect::<Vec<_>>());
        assert_eq!(plan, Ok(vec![42]));
    }

    #[test]
    fn the_count_defaults_and_can_be_raised() {
        assert_eq!(plan(None, None).map(|plan| plan.seeds().count()), Ok(200));
        assert_eq!(
            plan(None, Some("3")).map(|plan| plan.seeds().collect::<Vec<_>>()),
            Ok(vec![1, 2, 3])
        );
    }

    #[test]
    fn a_value_that_is_not_a_number_is_an_error() {
        let error = plan(Some("seven"), None)
            .err()
            .map(|error| error.to_string());
        assert_eq!(
            error.as_deref(),
            Some("BAUKIT_SIM_SEED=\"seven\" is not an unsigned 64-bit number")
        );
    }
}
