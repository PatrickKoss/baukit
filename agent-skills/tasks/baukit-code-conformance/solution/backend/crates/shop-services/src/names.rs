//! Names for exports.

use shop_ports::Clock;

/// The longest of `names`, or `None` without any.
#[must_use]
pub fn longest(names: &[String]) -> Option<&str> {
    names
        .iter()
        .map(String::as_str)
        .max_by_key(|name| name.len())
}

/// The whole seconds of the clock, for the name of an export file.
#[must_use]
pub fn export_stamp(clock: &impl Clock) -> i64 {
    clock.now().as_second()
}
