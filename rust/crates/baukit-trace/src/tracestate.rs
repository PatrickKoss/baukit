//! The Lamport clock as a W3C `tracestate` list member, `baukit=lc:<n>`.

/// `tracestate` key of the Lamport clock entry.
pub const TRACESTATE_KEY: &str = "baukit";
const VALUE_PREFIX: &str = "lc:";
/// W3C Trace Context allows at most 32 list members.
const MAX_MEMBERS: usize = 32;

/// Puts `clock` first in `tracestate` and drops any older `baukit` entry.
/// Members beyond the 32 the W3C format allows are cut from the end.
#[must_use]
pub fn with_clock(tracestate: Option<&str>, clock: u64) -> String {
    let entry = format!("{TRACESTATE_KEY}={VALUE_PREFIX}{clock}");
    let others = tracestate
        .into_iter()
        .flat_map(|state| state.split(','))
        .map(str::trim)
        .filter(|member| !member.is_empty() && key_of(member) != Some(TRACESTATE_KEY));
    std::iter::once(entry.as_str())
        .chain(others)
        .take(MAX_MEMBERS)
        .collect::<Vec<_>>()
        .join(",")
}

/// The Lamport clock in `tracestate`, if it has a well-formed `baukit` entry.
#[must_use]
pub fn clock_of(tracestate: &str) -> Option<u64> {
    tracestate
        .split(',')
        .map(str::trim)
        .find(|member| key_of(member) == Some(TRACESTATE_KEY))
        .and_then(|member| member.split_once('='))
        .and_then(|(_, value)| value.strip_prefix(VALUE_PREFIX))
        .and_then(|digits| digits.parse().ok())
}

fn key_of(member: &str) -> Option<&str> {
    member.split_once('=').map(|(key, _)| key.trim())
}

#[cfg(test)]
mod tests {
    use super::{clock_of, with_clock};

    #[test]
    fn adds_the_entry_first_and_replaces_an_old_one() {
        let state = with_clock(Some("vendor=a, baukit=lc:3,other=b"), 7);
        assert_eq!(state, "baukit=lc:7,vendor=a,other=b");
        assert_eq!(clock_of(&state), Some(7));
    }

    #[test]
    fn starts_a_new_tracestate() {
        assert_eq!(with_clock(None, 1), "baukit=lc:1");
    }

    #[test]
    fn keeps_at_most_32_members() {
        let many = (0..40)
            .map(|index| format!("k{index}=v"))
            .collect::<Vec<_>>()
            .join(",");
        let state = with_clock(Some(&many), 2);
        assert_eq!(state.split(',').count(), 32);
        assert!(state.starts_with("baukit=lc:2,k0=v"));
    }

    #[test]
    fn ignores_missing_and_malformed_entries() {
        assert_eq!(clock_of("vendor=a"), None);
        assert_eq!(clock_of("baukit=lc:x"), None);
        assert_eq!(clock_of("baukit=7"), None);
        assert_eq!(clock_of(""), None);
    }
}
