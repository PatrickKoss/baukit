use baukit_erasure::{
    ERASURE_STEPS_TOTAL, ErasureHashKeys, PostgresErasureStore, test_support::test_root_key,
};

fn zero_series(snapshotter: &metrics_util::debugging::Snapshotter, name: &str) -> usize {
    snapshotter
        .snapshot()
        .into_vec()
        .into_iter()
        .filter(|(key, _, _, value)| {
            key.key().name() == name
                && matches!(value, metrics_util::debugging::DebugValue::Counter(0))
        })
        .count()
}

#[tokio::test]
async fn building_the_store_registers_every_step_at_zero() -> Result<(), Box<dyn std::error::Error>>
{
    let pool = sqlx::PgPool::connect_lazy("postgres://localhost/unused")?;
    let recorder = metrics_util::debugging::DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let keys = ErasureHashKeys::new(pool.clone(), test_root_key())?;
    metrics::with_local_recorder(&recorder, || PostgresErasureStore::new(pool, keys));
    assert_eq!(zero_series(&snapshotter, ERASURE_STEPS_TOTAL), 12);
    Ok(())
}
