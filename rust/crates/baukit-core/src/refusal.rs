//! Expected refusals, told apart from faults.

/// Tells which errors of a type are expected refusals and which are faults.
///
/// `baukit_trace::log_failure` logs the first at INFO and the second at WARN.
pub trait ExpectedRefusal {
    /// Whether the caller asked for something the product declines by its rules, while every part of
    /// the service works. A failed dependency, corrupt data and a broken invariant are faults.
    ///
    /// Match every variant without a wildcard, so that a new one does not compile until it is
    /// classified.
    fn is_expected_refusal(&self) -> bool;
}
