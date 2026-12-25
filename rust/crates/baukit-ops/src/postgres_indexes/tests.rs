use std::{error::Error, fs, path::Path, time::Duration};

use baukit_config::{DatabaseConfig, LiveSecret, Secret};
use baukit_test::{PostgresTestContainer, PostgresTestOptions, start_postgres};
use sqlx::{Connection as _, migrate::Migrator};
use tempfile::TempDir;
use tokio::task::JoinHandle;

use super::*;
use crate::connect_for_migrations;

const STARTUP_BUDGET: Duration = Duration::from_secs(60);
const SHORT_LOCK_TIMEOUT: Duration = Duration::from_secs(1);
const LONG_LOCK_TIMEOUT: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(50);
const POLLS: usize = 400;
const TABLES: &str = "
    CREATE TABLE items (id bigint PRIMARY KEY, owner bigint NOT NULL);
    CREATE TABLE unrelated (id bigint PRIMARY KEY);
    INSERT INTO items SELECT n, n % 100 FROM generate_series(1, 1000) n;";
const PLAIN_INDEX: &str = "-- no-transaction
CREATE INDEX CONCURRENTLY IF NOT EXISTS items_owner ON items (owner);";
const UNIQUE_INDEX: &str = "-- no-transaction
CREATE UNIQUE INDEX CONCURRENTLY IF NOT EXISTS items_owner ON items (owner);";
const NEEDS_THE_INDEX: &str = "DO $$ BEGIN
    IF NOT (SELECT indisvalid FROM pg_index WHERE indexrelid = 'items_owner'::regclass) THEN
        RAISE EXCEPTION 'items_owner is invalid';
    END IF;
END $$;";
const OPEN_READER: &str = "BEGIN ISOLATION LEVEL REPEATABLE READ; SELECT * FROM unrelated";
const OPEN_WRITER: &str = "BEGIN; UPDATE items SET owner = owner WHERE id = 1";

type Outcome<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

fn config(url: &str, lock_timeout: Duration) -> DatabaseConfig {
    DatabaseConfig {
        url: LiveSecret::fixed(Secret::new(url.to_owned())),
        lock_timeout,
        ..DatabaseConfig::default()
    }
}

fn migrations(files: &[&str]) -> Outcome<TempDir> {
    let folder = tempfile::tempdir()?;
    for (number, sql) in (1..).zip(files) {
        fs::write(folder.path().join(format!("{number:04}_step.sql")), sql)?;
    }
    Ok(folder)
}

async fn migrate_program(
    url: &str,
    lock_timeout: Duration,
    migrations: &Path,
) -> Outcome<IndexRepair> {
    let pool = connect_for_migrations(&config(url, lock_timeout), STARTUP_BUDGET).await?;
    let applied = Migrator::new(migrations).await?.run(&pool).await;
    let repaired = repair_invalid_indexes(&pool).await;
    pool.close().await;
    applied?;
    Ok(repaired?)
}

async fn hold_open(url: &str, statements: &'static str) -> Outcome<PgConnection> {
    let mut connection = PgConnection::connect(url).await?;
    sqlx::raw_sql(statements).execute(&mut connection).await?;
    Ok(connection)
}

async fn all_invalid(pool: &PgPool) -> Outcome<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT indexrelid::regclass::text FROM pg_index WHERE NOT indisvalid ORDER BY 1",
    )
    .fetch_all(pool)
    .await?)
}

async fn is_valid(pool: &PgPool, index: &str) -> Outcome<Option<bool>> {
    Ok(
        sqlx::query_scalar("SELECT indisvalid FROM pg_index WHERE indexrelid = to_regclass($1)")
            .bind(index)
            .fetch_optional(pool)
            .await?,
    )
}

async fn waiting_build(pool: &PgPool) -> Outcome<i32> {
    for _ in 0..POLLS {
        let pid = sqlx::query_scalar(
            "SELECT a.pid FROM pg_stat_activity a JOIN pg_stat_progress_create_index p ON p.pid = a.pid
             WHERE p.datname = current_database() AND a.wait_event_type = 'Lock'",
        )
        .fetch_optional(pool)
        .await?;
        if let Some(pid) = pid {
            return Ok(pid);
        }
        tokio::time::sleep(POLL).await;
    }
    Err("no index build waited for a lock".into())
}

async fn cancel_a_build(url: &str, pool: &PgPool, statement: &'static str) -> Outcome {
    let holder = hold_open(url, OPEN_WRITER).await?;
    let build = spawn_statement(PgConnection::connect(url).await?, statement);
    let pid = waiting_build(pool).await?;
    sqlx::query("SELECT pg_cancel_backend($1)")
        .bind(pid)
        .execute(pool)
        .await?;
    build.await?.expect_err("the build was cancelled");
    holder.close().await?;
    Ok(())
}

fn spawn_statement(
    mut connection: PgConnection,
    statement: &'static str,
) -> JoinHandle<Result<(), sqlx::Error>> {
    tokio::spawn(async move {
        sqlx::raw_sql(statement).execute(&mut connection).await?;
        connection.close().await
    })
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_second_migrate_run_rebuilds_the_index_of_an_interrupted_one() -> Outcome {
    let container = start_postgres().await?;
    let url = container.connection_url();
    let pool = PgPool::connect(url).await?;
    let steps = migrations(&[TABLES, PLAIN_INDEX])?;

    let reader = hold_open_after_tables(url, &steps).await?;
    let migrate = {
        let (url, folder) = (url.to_owned(), steps.path().to_owned());
        tokio::spawn(async move { migrate_program(&url, SHORT_LOCK_TIMEOUT, &folder).await })
    };
    let pid = waiting_build(&pool).await?;
    sqlx::query("SELECT pg_cancel_backend($1)")
        .bind(pid)
        .execute(&pool)
        .await?;
    let error = migrate.await?.expect_err("the build was cancelled");
    assert!(error.to_string().contains("user request"), "{error}");
    assert_eq!(is_valid(&pool, "items_owner").await?, Some(false));
    reader.close().await?;

    let repair = migrate_program(url, SHORT_LOCK_TIMEOUT, steps.path()).await?;

    assert_eq!(is_valid(&pool, "items_owner").await?, Some(true));
    assert_eq!(repair.rebuilt, ["public.items_owner"]);
    assert_eq!(all_invalid(&pool).await?, Vec::<String>::new());
    let third = migrate_program(url, SHORT_LOCK_TIMEOUT, steps.path()).await?;
    assert!(third.is_empty(), "{third}");
    Ok(())
}

async fn hold_open_after_tables(url: &str, steps: &TempDir) -> Outcome<PgConnection> {
    let index = steps.path().join("0002_step.sql");
    let parked = steps.path().join("0002_step.parked");
    fs::rename(&index, &parked)?;
    migrate_program(url, SHORT_LOCK_TIMEOUT, steps.path()).await?;
    fs::rename(&parked, &index)?;
    hold_open(url, OPEN_READER).await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_migration_that_needs_the_index_passes_after_the_failed_run_repaired_it() -> Outcome {
    let container = start_postgres().await?;
    let url = container.connection_url();
    let pool = PgPool::connect(url).await?;
    sqlx::raw_sql(TABLES).execute(&pool).await?;
    cancel_a_build(
        url,
        &pool,
        "CREATE INDEX CONCURRENTLY items_owner ON items (owner)",
    )
    .await?;
    let steps = migrations(&[PLAIN_INDEX, NEEDS_THE_INDEX])?;

    let error = migrate_program(url, SHORT_LOCK_TIMEOUT, steps.path())
        .await
        .expect_err("the second migration finds the index invalid");
    assert!(
        error.to_string().contains("items_owner is invalid"),
        "{error}"
    );

    let repair = migrate_program(url, SHORT_LOCK_TIMEOUT, steps.path()).await?;
    assert!(repair.is_empty(), "{repair}");
    assert_eq!(is_valid(&pool, "items_owner").await?, Some(true));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_unique_index_over_duplicate_rows_fails_every_run_and_is_named() -> Outcome {
    let container = start_postgres().await?;
    let url = container.connection_url();
    let pool = PgPool::connect(url).await?;
    let steps = migrations(&[TABLES, UNIQUE_INDEX])?;
    migrate_program(url, SHORT_LOCK_TIMEOUT, steps.path())
        .await
        .expect_err("the rows are not unique");

    for _ in 0..2 {
        let error = migrate_program(url, SHORT_LOCK_TIMEOUT, steps.path())
            .await
            .expect_err("the index cannot be rebuilt");
        assert!(error.to_string().contains("public.items_owner:"), "{error}");
        assert_eq!(all_invalid(&pool).await?, ["items_owner"]);
    }

    sqlx::query("UPDATE items SET owner = id")
        .execute(&pool)
        .await?;
    let repair = migrate_program(url, SHORT_LOCK_TIMEOUT, steps.path()).await?;
    assert_eq!(repair.rebuilt, ["public.items_owner"]);
    assert_eq!(all_invalid(&pool).await?, Vec::<String>::new());
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_transaction_longer_than_the_lock_timeout_fails_the_repair_until_it_ends() -> Outcome {
    let container = start_postgres().await?;
    let url = container.connection_url();
    let pool = PgPool::connect(url).await?;
    sqlx::raw_sql(TABLES).execute(&pool).await?;
    cancel_a_build(
        url,
        &pool,
        "CREATE INDEX CONCURRENTLY items_owner ON items (owner)",
    )
    .await?;
    let steps = migrations(&[PLAIN_INDEX])?;
    let writer = hold_open(url, OPEN_WRITER).await?;

    let error = migrate_program(url, SHORT_LOCK_TIMEOUT, steps.path())
        .await
        .expect_err("the writer stays open");
    assert!(error.to_string().contains("public.items_owner:"), "{error}");
    assert!(error.to_string().contains("lock timeout"), "{error}");

    writer.close().await?;
    migrate_program(url, SHORT_LOCK_TIMEOUT, steps.path()).await?;
    assert_eq!(is_valid(&pool, "items_owner").await?, Some(true));
    assert_eq!(all_invalid(&pool).await?, Vec::<String>::new());
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn two_migrate_programs_at_once_repair_one_after_the_other() -> Outcome {
    let container = start_postgres().await?;
    let url = container.connection_url();
    let pool = PgPool::connect(url).await?;
    sqlx::raw_sql(TABLES).execute(&pool).await?;
    cancel_a_build(
        url,
        &pool,
        "CREATE INDEX CONCURRENTLY items_owner ON items (owner)",
    )
    .await?;
    sqlx::query("CREATE INDEX items_id_owner ON items (id, owner)")
        .execute(&pool)
        .await?;
    cancel_a_build(url, &pool, "REINDEX INDEX CONCURRENTLY items_id_owner").await?;
    assert_eq!(
        all_invalid(&pool).await?,
        ["items_id_owner_ccnew", "items_owner"]
    );
    let steps = migrations(&[PLAIN_INDEX])?;
    let writer = hold_open(url, OPEN_WRITER).await?;

    let programs = async {
        tokio::join!(
            migrate_program(url, LONG_LOCK_TIMEOUT, steps.path()),
            migrate_program(url, LONG_LOCK_TIMEOUT, steps.path())
        )
    };
    let release = async {
        both_programs_reached_the_repair(&pool).await?;
        writer.close().await?;
        Outcome::Ok(())
    };
    let ((first, second), released) = tokio::join!(programs, release);
    released?;

    let (first, second) = (first?, second?);
    let (worker, idle) = if first.is_empty() {
        (second, first)
    } else {
        (first, second)
    };
    assert_eq!(worker.rebuilt, ["public.items_owner"]);
    assert_eq!(worker.dropped, ["public.items_id_owner_ccnew"]);
    assert!(idle.is_empty(), "{idle}");
    assert_eq!(all_invalid(&pool).await?, Vec::<String>::new());
    assert_eq!(is_valid(&pool, "items_owner").await?, Some(true));
    assert_eq!(is_valid(&pool, "items_id_owner").await?, Some(true));
    Ok(())
}

async fn both_programs_reached_the_repair(pool: &PgPool) -> Outcome {
    let mut queries = Vec::<String>::new();
    for _ in 0..POLLS {
        queries = sqlx::query_scalar(
            "SELECT query FROM pg_stat_activity
             WHERE datname = current_database() AND query NOT LIKE '%pg_stat_activity%'",
        )
        .fetch_all(pool)
        .await?;
        let repairs = queries
            .iter()
            .any(|query| query.starts_with("DROP INDEX CONCURRENTLY"));
        let waits = queries
            .iter()
            .any(|query| query.starts_with("SELECT pg_try_advisory_lock"));
        if repairs && waits {
            return Ok(());
        }
        tokio::time::sleep(POLL).await;
    }
    Err(format!("the two programs never met in the repair: {queries:?}").into())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_running_build_of_another_session_survives() -> Outcome {
    let container = PostgresTestOptions::new()
        .with_own_container()
        .start()
        .await
        .expect("start a PostgreSQL of its own, because its roles would outlive the test");
    let url = shop_with_a_migrate_login(&container).await?;
    let pool = connect_for_migrations(&config(&url, SHORT_LOCK_TIMEOUT), STARTUP_BUDGET).await?;
    sqlx::raw_sql(TABLES).execute(&pool).await?;
    sqlx::query("CREATE INDEX items_id_owner ON items (id, owner)")
        .execute(&pool)
        .await?;

    let shop = with_database(container.connection_url(), "shop");
    let admin = PgPool::connect(&shop).await?;
    for (statement, unfinished) in [
        (
            "CREATE INDEX CONCURRENTLY items_owner ON items (owner)",
            "items_owner",
        ),
        (
            "REINDEX INDEX CONCURRENTLY items_id_owner",
            "items_id_owner_ccnew",
        ),
    ] {
        let writer = hold_open(&url, OPEN_WRITER).await?;
        let builder =
            connect_for_migrations(&config(&url, LONG_LOCK_TIMEOUT), STARTUP_BUDGET).await?;
        let build = spawn_statement(builder.acquire().await?.detach(), statement);
        waiting_build(&admin).await?;
        assert_eq!(all_invalid(&admin).await?, [unfinished]);

        let repair = repair_invalid_indexes(&pool).await?;
        assert_eq!(repair.building, [format!("public.{unfinished}")]);
        assert!(repair.rebuilt.is_empty() && repair.dropped.is_empty());
        assert_eq!(is_valid(&admin, unfinished).await?, Some(false));

        writer.close().await?;
        build.await??;
        assert_eq!(all_invalid(&admin).await?, Vec::<String>::new());
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn the_migrate_login_repairs_the_indexes_of_the_owner_and_names_foreign_ones() -> Outcome {
    let container = PostgresTestOptions::new()
        .with_own_container()
        .start()
        .await
        .expect("start a PostgreSQL of its own, because its roles would outlive the test");
    let url = shop_with_a_migrate_login(&container).await?;
    let pool = connect_for_migrations(&config(&url, SHORT_LOCK_TIMEOUT), STARTUP_BUDGET).await?;
    sqlx::raw_sql(TABLES).execute(&pool).await?;
    let shop = with_database(container.connection_url(), "shop");
    let admin = PgPool::connect(&shop).await?;
    cancel_a_build(
        &shop,
        &admin,
        "CREATE INDEX CONCURRENTLY \"Items owner\" ON items (owner)",
    )
    .await?;

    let repair = repair_invalid_indexes(&pool).await?;
    assert_eq!(repair.rebuilt, ["public.\"Items owner\""]);

    cancel_a_build(
        &shop,
        &admin,
        "CREATE INDEX CONCURRENTLY items_owner ON items (owner)",
    )
    .await?;
    sqlx::query("ALTER TABLE items OWNER TO postgres")
        .execute(&admin)
        .await?;
    let error = repair_invalid_indexes(&pool)
        .await
        .expect_err("the login does not own the index");
    assert!(error.to_string().contains("public.items_owner:"), "{error}");
    assert!(error.to_string().contains("permission denied"), "{error}");
    Ok(())
}

async fn shop_with_a_migrate_login(container: &PostgresTestContainer) -> Outcome<String> {
    let admin = PgPool::connect(container.connection_url()).await?;
    for statement in [
        "CREATE ROLE shop_schema",
        "CREATE ROLE shop_migrate LOGIN PASSWORD 'm' IN ROLE shop_schema",
        "CREATE DATABASE shop OWNER shop_schema",
    ] {
        sqlx::query(statement).execute(&admin).await?;
    }
    let shop = with_database(container.connection_url(), "shop");
    let (_, server) = shop.rsplit_once('@').ok_or("the URL has no login")?;
    Ok(format!("postgres://shop_migrate:m@{server}"))
}

fn with_database(url: &str, database: &str) -> String {
    let (server, _) = url.rsplit_once('/').expect("a database in the URL");
    format!("{server}/{database}")
}
