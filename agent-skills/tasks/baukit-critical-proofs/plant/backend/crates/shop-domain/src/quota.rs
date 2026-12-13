/// The storage a customer uses after adding `requested` bytes, or `None` when that is over `limit`.
#[must_use]
pub fn quota_after(used: u64, requested: u64, limit: u64) -> Option<u64> {
    used.checked_add(requested).filter(|total| *total <= limit)
}
