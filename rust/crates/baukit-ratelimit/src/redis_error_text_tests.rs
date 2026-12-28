use std::{
    error::Error,
    fmt::Debug,
    time::{Duration, SystemTime},
};

use redis::aio::MultiplexedConnection;

use crate::{
    AmountBudgetStore as _, Quota, RateLimitStore as _, RateLimitStoreError, RedisRateLimitStore,
    redis_scripts::{AMOUNT_BUDGET_SCRIPT, RELEASE_AMOUNT_SCRIPT, TOKEN_BUCKET_SCRIPT},
};

type TestResult = Result<(), Box<dyn Error>>;

const SUBJECT: &str = "person@example.invalid";
const BUCKET: &str = "bucket:person@example.invalid";
const AMOUNT: &str = "amount:person@example.invalid";
const PASSWORD: &str = "local-test";

async fn run(connection: &mut MultiplexedConnection, command: &str) -> TestResult {
    let mut words = command.split(' ');
    let mut parsed = redis::cmd(words.next().ok_or("no command")?);
    for word in words {
        parsed.arg(word);
    }
    parsed.query_async::<redis::Value>(connection).await?;
    Ok(())
}

async fn consume(store: &RedisRateLimitStore) -> Result<(), RateLimitStoreError> {
    let quota = Quota::new(5, Duration::from_secs(60), 0).map_err(RateLimitStoreError::new)?;
    store.check_and_consume(BUCKET, quota).await.map(drop)
}

async fn consume_amount(store: &RedisRateLimitStore) -> Result<(), RateLimitStoreError> {
    let now = SystemTime::now();
    let reset_at = now + Duration::from_secs(60);
    store
        .check_and_consume_amount(AMOUNT, 1, 10, now, reset_at)
        .await
        .map(drop)
}

async fn release_amount(store: &RedisRateLimitStore) -> Result<(), RateLimitStoreError> {
    let now = SystemTime::now();
    let reset_at = now + Duration::from_secs(60);
    store
        .release_amount(AMOUNT, 1, 10, now, reset_at)
        .await
        .map(drop)
}

/// The failure says `cause` and names nobody.
#[track_caller]
fn assert_names_nobody<T: Debug>(result: Result<T, RateLimitStoreError>, cause: &str) {
    let error = result.expect_err("Redis refuses the command");
    let text = format!("{error} {error:?}");
    assert!(text.contains(cause), "`{cause}` is not in {text}");
    for part in [SUBJECT, "person", "example.invalid"] {
        assert!(!text.contains(part), "`{part}` is in {text}");
    }
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn no_redis_error_repeats_the_subject_of_a_key() -> TestResult {
    let fixture = baukit_test::RedisTestOptions::new()
        .with_own_container("modifies ACLs, commands and the memory limit")
        .start()
        .await?;
    let url = fixture.connection_url();
    let client = redis::Client::open(url)?;
    let mut admin = client.get_multiplexed_async_connection().await?;
    let store = RedisRateLimitStore::connect(url).await?;

    run(&mut admin, &format!("SET {BUCKET} {SUBJECT}")).await?;
    assert_names_nobody(consume(&store).await, "WRONGTYPE");
    run(&mut admin, &format!("HSET {AMOUNT} name {SUBJECT}")).await?;
    assert_names_nobody(consume_amount(&store).await, "WRONGTYPE");
    assert_names_nobody(release_amount(&store).await, "WRONGTYPE");
    run(&mut admin, "FLUSHDB").await?;
    run(&mut admin, &format!("SET {AMOUNT} 1.5")).await?;
    assert_names_nobody(consume_amount(&store).await, "not an integer");
    run(&mut admin, "FLUSHDB").await?;

    for (user, rules, cause) in [
        ("other-keys", "~other:* +@all", "key"),
        ("no-eval", "~* +@all -eval", "permission"),
        ("no-write", "~* +@all -hset -incrby -set", "command"),
    ] {
        run(
            &mut admin,
            &format!("ACL SETUSER {user} on >{PASSWORD} {rules}"),
        )
        .await?;
        let limited_url = url.replacen("redis://", &format!("redis://{user}:{PASSWORD}@"), 1);
        let limited = RedisRateLimitStore::connect(limited_url.as_str()).await?;
        assert_names_nobody(consume(&limited).await, cause);
        assert_names_nobody(consume_amount(&limited).await, cause);
    }

    for script in [
        TOKEN_BUCKET_SCRIPT,
        AMOUNT_BUDGET_SCRIPT,
        RELEASE_AMOUNT_SCRIPT,
    ] {
        let mut without_eval = redis::cmd("NO_EVAL");
        without_eval.arg(script).arg(1).arg(BUCKET);
        let unknown = without_eval.query_async::<redis::Value>(&mut admin).await;
        assert_names_nobody(unknown.map_err(RateLimitStoreError::new), "unknown command");
    }

    run(&mut admin, "CONFIG SET maxmemory 1").await?;
    assert_names_nobody(consume(&store).await, "OOM");
    assert_names_nobody(consume_amount(&store).await, "OOM");
    run(&mut admin, "CONFIG SET maxmemory 0").await?;
    Ok(())
}
