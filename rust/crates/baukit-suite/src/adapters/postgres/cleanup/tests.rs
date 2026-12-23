use std::time::Duration;

use baukit_test::CuttableLink;
use jiff::Timestamp;
use sqlx::{Connection as _, PgConnection, PgPool};
use tokio::time::{sleep, timeout};
use uuid::Uuid;

use super::run;
use crate::ports::{SuiteCleanupOutcome, SuiteStoreError};

const LIMIT: Duration = Duration::from_millis(500);
const HANGS: Duration = Duration::from_secs(10);
const OWNER_LOCK: &str = "SELECT pg_advisory_xact_lock(hashtextextended($1,0))";
const WAITS_FOR_OWNER: &str = "SELECT EXISTS(SELECT FROM pg_stat_activity WHERE wait_event='advisory' AND datname=current_database())";

async fn cleanup(pool: &PgPool) -> Result<SuiteCleanupOutcome, SuiteStoreError> {
    timeout(HANGS, run(pool, Timestamp::now(), LIMIT))
        .await
        .expect("the pass ends")
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_cut_in_the_middle_of_a_pass_ends_it_and_the_next_pass_works() {
    let server = baukit_test::start_postgres()
        .await
        .expect("start PostgreSQL");
    let mut admin = PgConnection::connect(server.connection_url())
        .await
        .expect("connect");
    for migration in [
        baukit_jobs::POSTGRES_MIGRATION_SQL,
        baukit_jobs::POSTGRES_MIGRATION_0002_SQL,
        baukit_jobs::POSTGRES_MIGRATION_0003_SQL,
        baukit_jobs::POSTGRES_MIGRATION_0004_SQL,
        crate::SUITE_MIGRATION_SQL,
        crate::SUITE_RUNTIME_MIGRATION_SQL,
        crate::SUITE_LOCK_ORDER_MIGRATION_SQL,
        crate::SUITE_RECORD_IDS_MIGRATION_SQL,
        crate::SUITE_DELIVERY_PROBES_MIGRATION_SQL,
        crate::SUITE_LINK_WITHHELD_MIGRATION_SQL,
    ] {
        sqlx::raw_sql(migration)
            .execute(&mut admin)
            .await
            .expect("migrate");
    }
    let owner = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO suite_link_requests(id,user_id,peer_app,state_hash,verifier_ciphertext, \
         verifier_nonce,verifier_key_version,client_state_nonce,return_url,expires_at) \
         VALUES($1,$2,'peer','state','','',1,'','',now()-interval '2 days')",
    )
    .bind(Uuid::now_v7())
    .bind(owner)
    .execute(&mut admin)
    .await
    .expect("an expired request");
    let link = CuttableLink::open(server.connection_url())
        .await
        .expect("open the link");
    let pool = link.pool_of_one().await.expect("connect");

    let mut holds_owner = admin.begin().await.expect("begin");
    sqlx::query(OWNER_LOCK)
        .bind(format!("baukit_suite.owner:{owner}"))
        .execute(&mut *holds_owner)
        .await
        .expect("lock the owner");
    let cut_at_the_owner = async {
        while !sqlx::query_scalar::<_, bool>(WAITS_FOR_OWNER)
            .fetch_one(&mut *holds_owner)
            .await
            .expect("activity")
        {
            sleep(Duration::from_millis(10)).await;
        }
        link.cut();
    };
    let (failed, ()) = tokio::join!(cleanup(&pool), cut_at_the_owner);
    failed.expect_err("no answer");
    sqlx::query(
        "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE wait_event='advisory' AND datname=current_database()",
    )
    .execute(&mut *holds_owner)
    .await
    .expect("the server ends the lost session");
    holds_owner.commit().await.expect("unlock the owner");

    let outcome = cleanup(&pool).await.expect("the next pass works");

    assert_eq!(outcome.requests, 1);
}
