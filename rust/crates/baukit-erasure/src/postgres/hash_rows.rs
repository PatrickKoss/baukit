use std::collections::BTreeMap;

use baukit_credential_vault::managed::{
    ManagedKeyError, PostgresKeyRingStep, ResealBatch, RingKeys, SealedRows,
};

const COUNT_SQL: &str = "SELECT key_version, count(*) FROM (
    SELECT ring, key_version FROM erasure_fences
    UNION ALL
    SELECT ring, key_version FROM erasure_operations
) AS hashed WHERE ring = $1 GROUP BY key_version";

/// The fences and operations that name a key of the erasure hash ring.
///
/// Nobody can compute a hash again without the value, so the rotation moves no row. A key goes
/// once the product purged the last fence and the last operation that name it.
#[derive(Clone, Copy, Debug, Default)]
pub struct ErasureHashRows;

impl SealedRows<PostgresKeyRingStep> for ErasureHashRows {
    type Cursor = ();

    const RESEALS: bool = false;

    async fn count_by_version(
        &self,
        step: &mut PostgresKeyRingStep,
    ) -> Result<BTreeMap<i32, u64>, ManagedKeyError> {
        step.count_rows(COUNT_SQL).await
    }

    async fn reseal(
        &self,
        _step: &mut PostgresKeyRingStep,
        _keys: &RingKeys,
        _after: Option<&()>,
        _limit: u32,
    ) -> Result<ResealBatch<()>, ManagedKeyError> {
        Ok(ResealBatch {
            resealed: 0,
            unopenable: 0,
            next: None,
        })
    }
}
