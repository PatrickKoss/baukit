//! `lease_conformance` against real PostgreSQL: three table shapes pass, and two flawed stores fail
//! with the scenario and the fix.

use std::error::Error;

use baukit_test::protocol::{check_lease_conformance, lease_conformance};
use sqlx::PgPool;

use crate::lease_stores::{AttemptStore, SingleRowStore, TokenStore, TokenWrites, create_tables};

type TestResult = Result<(), Box<dyn Error>>;

#[tokio::test]
#[ignore = "requires Docker"]
async fn three_shapes_of_lease_tables_pass() -> TestResult {
    let postgres = baukit_test::start_postgres().await?;
    let pool = PgPool::connect(postgres.connection_url()).await?;
    create_tables(&pool).await?;

    lease_conformance(&TokenStore::new(pool.clone(), TokenWrites::CHECKED)).await;
    lease_conformance(&AttemptStore::new(pool.clone())).await;
    lease_conformance(&SingleRowStore::new(pool.clone())).await;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker"]
async fn a_release_by_id_and_a_reviving_extend_fail_with_the_fix() -> TestResult {
    let postgres = baukit_test::start_postgres().await?;
    let pool = PgPool::connect(postgres.connection_url()).await?;
    create_tables(&pool).await?;

    for (writes, expected) in [
        (
            TokenWrites {
                release: "UPDATE report_exports SET claim_token = NULL, locked_until = NULL \
                          WHERE id = $1 AND $2::uuid IS NOT NULL",
                ..TokenWrites::CHECKED
            },
            "takeover after expiry: release was applied for a claim that had lost the row to a \
             newer claim. Compare the token or the attempt number in its WHERE, not only the ID",
        ),
        (
            TokenWrites {
                extend: "UPDATE report_exports SET locked_until = now() + interval '5 minutes' \
                         WHERE id = $1 AND claim_token = $2",
                ..TokenWrites::CHECKED
            },
            "extend after expiry: extend revived a lease whose deadline had passed. Check in its \
             WHERE that the deadline is still in the future",
        ),
    ] {
        let error = check_lease_conformance(&TokenStore::new(pool.clone(), writes))
            .await
            .expect_err("a flawed store must fail");
        assert_eq!(error.to_string(), expected);
    }
    Ok(())
}
