//! RFC 9116 `security.txt`: the `Expires` window `baukit new` writes and `baukit check` enforces.

use std::{fmt, path::Path};

use anyhow::{Context, Result, ensure};

/// Days between issuing a `security.txt` and its `Expires` date.
pub const EXPIRES_LEAD_DAYS: i64 = 364;
/// `Expires` closer than this many days counts as due for renewal.
pub const RENEW_WITHIN_DAYS: i64 = 30;
/// RFC 9116 section 2.5.5: `Expires` should be less than a year ahead.
pub const MAX_AHEAD_DAYS: i64 = 365;

pub const FILE_NAME: &str = "security.txt";
const EXPIRES: &str = "expires";
const CANONICAL: &str = "canonical";
const WELL_KNOWN_PATH: &str = "/.well-known/security.txt";
const CONTACT: &str = "contact";
const MIDNIGHT_UTC: &str = "T00:00:00Z";
const SECONDS_PER_DAY: u64 = 86_400;
const DAYS_PER_ERA: i64 = 146_097;
const YEARS_PER_ERA: i64 = 400;
const EPOCH_SHIFT_DAYS: i64 = 719_468;
const MONTHS_PER_YEAR: u8 = 12;

/// A proleptic Gregorian calendar date.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct CivilDate {
    year: i64,
    month: i64,
    day: i64,
}

impl CivilDate {
    /// # Errors
    ///
    /// Fails when `month` or `day` does not exist in `year`.
    pub fn new(year: i64, month: u8, day: u8) -> Result<Self> {
        ensure!(
            (1..=MONTHS_PER_YEAR).contains(&month),
            "month {month} is out of range"
        );
        ensure!(
            day >= 1 && day <= days_in_month(year, month),
            "day {day} does not exist in {year}-{month:02}"
        );
        Ok(Self {
            year,
            month: i64::from(month),
            day: i64::from(day),
        })
    }

    /// The current UTC date from the system clock.
    ///
    /// # Errors
    ///
    /// Fails when the system clock is before 1970.
    pub fn today() -> Result<Self> {
        let seconds = crate::clock::unix_seconds()?;
        let days = i64::try_from(seconds / SECONDS_PER_DAY).context("system clock overflow")?;
        Ok(Self::from_days(days))
    }

    /// Parses `YYYY-MM-DD`.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.split('-');
        let (Some(year), Some(month), Some(day), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return None;
        };
        if year.len() != 4 || month.len() != 2 || day.len() != 2 {
            return None;
        }
        Self::new(year.parse().ok()?, month.parse().ok()?, day.parse().ok()?).ok()
    }

    #[must_use]
    pub fn add_days(self, days: i64) -> Self {
        Self::from_days(self.days() + days)
    }

    #[must_use]
    pub fn days_until(self, later: Self) -> i64 {
        later.days() - self.days()
    }

    /// Days since 1970-01-01 (Howard Hinnant's `days_from_civil`).
    fn days(self) -> i64 {
        let month = self.month;
        let year = if month <= 2 { self.year - 1 } else { self.year };
        let era = year.div_euclid(YEARS_PER_ERA);
        let year_of_era = year.rem_euclid(YEARS_PER_ERA);
        let shifted_month = (month + 9) % 12;
        let day_of_year = (153 * shifted_month + 2) / 5 + self.day - 1;
        let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
        era * DAYS_PER_ERA + day_of_era - EPOCH_SHIFT_DAYS
    }

    /// Inverse of [`Self::days`] (Howard Hinnant's `civil_from_days`).
    fn from_days(days: i64) -> Self {
        let shifted = days + EPOCH_SHIFT_DAYS;
        let era = shifted.div_euclid(DAYS_PER_ERA);
        let day_of_era = shifted.rem_euclid(DAYS_PER_ERA);
        let year_of_era =
            (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
        let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        let shifted_month = (5 * day_of_year + 2) / 153;
        let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
        let month = if shifted_month < 10 {
            shifted_month + 3
        } else {
            shifted_month - 9
        };
        let year = year_of_era + era * YEARS_PER_ERA + i64::from(month <= 2);
        Self { year, month, day }
    }
}

impl fmt::Display for CivilDate {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{:04}-{:02}-{:02}",
            self.year, self.month, self.day
        )
    }
}

const fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

const fn days_in_month(year: i64, month: u8) -> u8 {
    match month {
        2 if is_leap_year(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Every URI the API serves `security.txt` from: the testing and production hosts that
/// `deploy/gitops` routes to the API, `<app>-testing.<domain>` and `<app>.<domain>`.
#[must_use]
pub fn api_canonicals(app: &str, domain: &str) -> Vec<String> {
    [format!("{app}-testing.{domain}"), format!("{app}.{domain}")]
        .into_iter()
        .map(|host| format!("https://{host}{WELL_KNOWN_PATH}"))
        .collect()
}

/// The `expected` URIs that `text` does not list as `Canonical`.
#[must_use]
pub fn missing_canonicals<'a>(text: &str, expected: &'a [String]) -> Vec<&'a str> {
    let listed: Vec<String> = fields(text)
        .into_iter()
        .filter(|(name, _)| name == CANONICAL)
        .map(|(_, value)| value.to_owned())
        .collect();
    expected
        .iter()
        .filter(|uri| !listed.contains(uri))
        .map(String::as_str)
        .collect()
}

/// The `Expires` value for a file issued on `issued`.
#[must_use]
pub fn expires_value(issued: CivilDate) -> String {
    format!("{}{MIDNIGHT_UTC}", issued.add_days(EXPIRES_LEAD_DAYS))
}

/// What is wrong with a `security.txt`, judged on `today`. Empty means it passes.
#[must_use]
pub fn problems(text: &str, today: CivilDate) -> Vec<String> {
    let fields = fields(text);
    let mut problems = Vec::new();
    if !fields.iter().any(|(name, _)| name == CONTACT) {
        problems.push("missing the required `Contact` field".to_owned());
    }
    let expires: Vec<&str> = fields
        .iter()
        .filter(|(name, _)| name == EXPIRES)
        .map(|(_, value)| *value)
        .collect();
    match expires.as_slice() {
        [] => problems.push("missing the required `Expires` field".to_owned()),
        [value] => problems.extend(expires_problem(value, today)),
        _ => problems.push("`Expires` must appear only once".to_owned()),
    }
    problems
}

fn expires_problem(value: &str, today: CivilDate) -> Option<String> {
    let Some(date) = parse_date_time(value) else {
        return Some(format!(
            "`Expires: {value}` is not an RFC 3339 date-time such as 2027-01-31T00:00:00Z"
        ));
    };
    let remaining = today.days_until(date);
    if remaining < 0 {
        return Some(format!(
            "`Expires` passed on {date}; run `baukit check security-txt --update`"
        ));
    }
    if remaining <= RENEW_WITHIN_DAYS {
        return Some(format!(
            "`Expires` is {date}, within {RENEW_WITHIN_DAYS} days; run `baukit check security-txt --update`"
        ));
    }
    if remaining > MAX_AHEAD_DAYS {
        return Some(format!(
            "`Expires` is {date}, more than a year ahead (RFC 9116 section 2.5.5)"
        ));
    }
    None
}

/// The date of an RFC 3339 date-time. The time and offset are checked for shape only.
fn parse_date_time(value: &str) -> Option<CivilDate> {
    let (date, time) = value.split_once(['T', 't'])?;
    let offset_start = time.find(['Z', 'z', '+', '-'])?;
    let (clock, offset) = time.split_at(offset_start);
    let clock = clock.split('.').next()?;
    let is_clock = clock.len() == 8
        && clock.char_indices().all(|(index, ch)| {
            if index % 3 == 2 {
                ch == ':'
            } else {
                ch.is_ascii_digit()
            }
        });
    let is_offset =
        matches!(offset, "Z" | "z") || (offset.len() == 6 && offset.get(3..4) == Some(":"));
    (is_clock && is_offset).then_some(())?;
    CivilDate::parse(date)
}

/// Whether `path` is a `security.txt` whose two contents differ in nothing but the date it expires on.
pub(crate) fn differs_only_in_expiry(path: &Path, existing: &[u8], rendered: &[u8]) -> bool {
    let without_expiry = |bytes| -> Option<Vec<&str>> {
        let text = std::str::from_utf8(bytes).ok()?;
        let kept = |line: &&str| field(line).is_none_or(|(name, _)| name != EXPIRES);
        Some(text.split_inclusive('\n').filter(kept).collect())
    };
    path.file_name().is_some_and(|name| name == FILE_NAME)
        && without_expiry(existing).is_some_and(|text| Some(text) == without_expiry(rendered))
}

/// `text` with its `Expires` value set to [`expires_value`] of `today`.
#[must_use]
pub fn refresh(text: &str, today: CivilDate) -> String {
    let fresh = expires_value(today);
    let mut output = String::with_capacity(text.len());
    let mut replaced = false;
    for line in text.split_inclusive('\n') {
        if field(line).is_some_and(|(name, _)| name == EXPIRES) {
            output.push_str(&format!("Expires: {fresh}{}", line_ending(line)));
            replaced = true;
        } else {
            output.push_str(line);
        }
    }
    if !replaced {
        if !output.is_empty() && !output.ends_with('\n') {
            output.push('\n');
        }
        output.push_str(&format!("Expires: {fresh}\n"));
    }
    output
}

fn line_ending(line: &str) -> &'static str {
    if line.ends_with("\r\n") {
        "\r\n"
    } else if line.ends_with('\n') {
        "\n"
    } else {
        ""
    }
}

fn fields(text: &str) -> Vec<(String, &str)> {
    text.lines().filter_map(field).collect()
}

fn field(line: &str) -> Option<(String, &str)> {
    let line = line.trim();
    if line.starts_with('#') {
        return None;
    }
    let (name, value) = line.split_once(':')?;
    Some((name.trim().to_ascii_lowercase(), value.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(text: &str) -> anyhow::Result<CivilDate> {
        CivilDate::parse(text).context("valid test date")
    }

    fn file(expires: &str) -> String {
        format!("Contact: mailto:security@example.com\nExpires: {expires}\n")
    }

    #[test]
    fn day_arithmetic_crosses_leap_days_and_years() -> anyhow::Result<()> {
        assert_eq!(date("2028-02-28")?.add_days(1), date("2028-02-29")?);
        assert_eq!(date("2027-02-28")?.add_days(1), date("2027-03-01")?);
        assert_eq!(date("2026-12-31")?.add_days(1), date("2027-01-01")?);
        assert_eq!(date("1970-01-01")?.days(), 0);
        assert_eq!(date("2026-11-30")?.days_until(date("2027-11-29")?), 364);
        Ok(())
    }

    #[test]
    fn parse_rejects_impossible_dates() {
        assert_eq!(CivilDate::parse("2027-02-29"), None);
        assert_eq!(CivilDate::parse("2027-13-01"), None);
        assert_eq!(CivilDate::parse("27-01-01"), None);
    }

    #[test]
    fn generated_expiry_passes_on_the_issue_day() -> anyhow::Result<()> {
        let today = date("2026-11-30")?;
        assert_eq!(expires_value(today), "2027-11-29T00:00:00Z");
        assert!(problems(&file(&expires_value(today)), today).is_empty());
        Ok(())
    }

    #[test]
    fn expiry_in_the_past_fails() -> anyhow::Result<()> {
        let found = problems(&file("2026-11-29T23:59:59Z"), date("2026-11-30")?);
        assert!(
            found.iter().any(|problem| problem.contains("passed")),
            "{found:?}"
        );
        Ok(())
    }

    #[test]
    fn expiry_within_thirty_days_fails_and_after_passes() -> anyhow::Result<()> {
        let today = date("2026-11-30")?;
        assert_eq!(problems(&file("2026-12-30T00:00:00Z"), today).len(), 1);
        assert!(problems(&file("2026-12-31T00:00:00Z"), today).is_empty());
        Ok(())
    }

    #[test]
    fn expiry_more_than_a_year_ahead_fails() -> anyhow::Result<()> {
        let today = date("2026-11-30")?;
        assert!(problems(&file("2027-11-30T00:00:00+01:00"), today).is_empty());
        let found = problems(&file("2027-12-01T00:00:00Z"), today);
        assert!(
            found.iter().any(|problem| problem.contains("a year")),
            "{found:?}"
        );
        Ok(())
    }

    #[test]
    fn missing_or_repeated_fields_fail() -> anyhow::Result<()> {
        let today = date("2026-11-30")?;
        let no_contact = problems("Expires: 2027-06-01T00:00:00Z\n", today);
        assert_eq!(no_contact, ["missing the required `Contact` field"]);
        let no_expires = problems("Contact: https://example.com/report\n", today);
        assert_eq!(no_expires, ["missing the required `Expires` field"]);
        let twice = problems(
            "contact: a\nEXPIRES: 2027-06-01T00:00:00Z\nExpires: 2027-06-01T00:00:00Z\n",
            today,
        );
        assert_eq!(twice, ["`Expires` must appear only once"]);
        Ok(())
    }

    #[test]
    fn malformed_expiry_fails_and_comments_are_ignored() -> anyhow::Result<()> {
        let today = date("2026-11-30")?;
        assert_eq!(problems(&file("2027-06-01"), today).len(), 1);
        assert_eq!(problems(&file("2027-06-01T00:00Z"), today).len(), 1);
        let commented = "# Contact: nobody\nExpires: 2027-06-01T00:00:00Z\n";
        assert_eq!(problems(commented, today).len(), 1);
        Ok(())
    }

    #[test]
    fn canonicals_name_both_api_hosts_and_missing_ones_are_reported() {
        let expected = api_canonicals("shop", "example.org");
        assert_eq!(
            expected,
            [
                "https://shop-testing.example.org/.well-known/security.txt",
                "https://shop.example.org/.well-known/security.txt"
            ]
        );
        let text = "Canonical: https://shop.example.org/.well-known/security.txt\n";
        assert_eq!(
            missing_canonicals(text, &expected),
            ["https://shop-testing.example.org/.well-known/security.txt"]
        );
    }

    #[test]
    fn refresh_appends_a_missing_expiry() -> anyhow::Result<()> {
        let today = date("2026-11-30")?;
        assert_eq!(
            refresh("Contact: mailto:a@b", today),
            "Contact: mailto:a@b\nExpires: 2027-11-29T00:00:00Z\n"
        );
        Ok(())
    }

    #[test]
    fn refresh_rewrites_only_the_expiry_line() -> anyhow::Result<()> {
        let today = date("2026-11-30")?;
        let stale = "# keep\nContact: mailto:a@b\r\nexpires: 2020-01-01T00:00:00Z\r\nPolicy: x\n";
        assert_eq!(
            refresh(stale, today),
            "# keep\nContact: mailto:a@b\r\nExpires: 2027-11-29T00:00:00Z\r\nPolicy: x\n"
        );
        Ok(())
    }
}
