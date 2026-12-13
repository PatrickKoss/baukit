#![cfg(feature = "server")]
use baukit_config::Secret;
use baukit_data_subject::*;
use baukit_erasure::{
    ErasureHashKeys, ErasureService, IdentityRetention, NoAccountDeleter, PostgresErasureStore,
    test_support::test_root_key,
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
async fn building_the_store_registers_every_request_at_zero()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = sqlx::PgPool::connect_lazy("postgres://localhost/unused")?;
    let erasure = ErasureService::new(
        PostgresErasureStore::new(
            pool.clone(),
            ErasureHashKeys::new(pool.clone(), test_root_key())?,
        ),
        IdentityRetention::<NoAccountDeleter>::Retain,
    )?;
    let config = DataSubjectConfig::new(
        Service {
            name: "fixture".into(),
            version: "1".into(),
        },
        ["privacy".into()].into_iter().collect(),
        vec![IdentifierType::Email],
        ReceiptSigner::from_pkcs8_der(include_bytes!(
            "../../../../fixtures/data-subject/v1/test-only-private.der"
        ))?,
        Secret::new("registration-hash-key-at-least-32-bytes".into()),
        erasure,
    );
    let recorder = metrics_util::debugging::DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    metrics::with_local_recorder(&recorder, || PostgresDataSubjectStore::new(pool, config))?;
    assert_eq!(zero_series(&snapshotter, DATA_SUBJECT_REQUESTS_TOTAL), 8);
    Ok(())
}
