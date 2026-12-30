//! The plan of the page query, also after PostgreSQL may switch to a generic plan.

use std::{error::Error, path::PathBuf};

use baukit_core::pagination::PageParams;
use jiff::Timestamp;
use serde_json::Value;
use sqlx::{AssertSqlSafe, PgPool, Row as _};
use uuid::Uuid;

use super::{
    ActivityFilter, FeedOwner, ViaFilter,
    filter::PageQuery,
    postgres::{BEGIN_LIST, page_statement},
};
use crate::Code;

const START_SECOND: i64 = 1_800_000_000;
const DAY_SECONDS: i64 = 24 * 60 * 60;
const OWNERS: u32 = 50;
const ENTRIES: u32 = 100_000;
/// PostgreSQL considers a generic plan from the sixth run on.
const RUNS: usize = 10;

fn owner(number: u32) -> FeedOwner {
    FeedOwner::Account(Uuid::from_u128(u128::from(number)))
}

/// Entries of 80 days in the order they happened. Owner 1 has half of them.
async fn fill(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO baukit_activity_feeds (feed, owner_kind, owner_id, created_at) \
         SELECT gen_random_uuid(), 'account', lpad(to_hex(n), 32, '0')::uuid, now() \
         FROM generate_series(1, $1) n",
    )
    .bind(i64::from(OWNERS))
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO baukit_activity_entries (feed, id, occurred_at, action, outcome, actor_kind, \
         via, via_id, target_kind, target_id, item_count) \
         SELECT f.feed, (lpad(to_hex($1 * 1000 + n * 69120), 12, '0') || '7' || \
             substr(md5(n::text), 1, 3) || '8' || substr(md5(n::text), 4, 15))::uuid, \
           to_timestamp($1 + n * 69.12), 'note.' || (n % 7), 'succeeded', 'self', 'api_token', \
           lpad(to_hex(n % 5), 32, '0')::uuid, 'note', lpad(to_hex(n % 1000), 32, '0')::uuid, 1 \
         FROM generate_series(1, $2) n JOIN baukit_activity_feeds f ON f.owner_id = \
           lpad(to_hex(CASE WHEN n % 2 = 0 THEN 1 ELSE 2 + (n / 2) % ($3 - 1) END), 32, '0')::uuid",
    )
    .bind(START_SECOND)
    .bind(i64::from(ENTRIES))
    .bind(i64::from(OWNERS))
    .execute(pool)
    .await?;
    sqlx::query("VACUUM ANALYZE baukit_activity_entries, baukit_activity_feeds")
        .execute(pool)
        .await?;
    Ok(())
}

fn filters() -> Result<Vec<(&'static str, ActivityFilter)>, Box<dyn Error>> {
    let from = Timestamp::from_second(START_SECOND)?;
    let to = Timestamp::from_second(START_SECOND + 80 * DAY_SECONDS)?;
    let all = ActivityFilter::new(from, to)?;
    let two_kinds = vec![Code::new("note.1")?, Code::new("note.2")?];
    let token = ViaFilter::Credential(Uuid::from_u128(3));
    let unused = ViaFilter::Credential(Uuid::from_u128(900));
    let note = Uuid::from_u128(40);
    Ok(vec![
        ("no filter", all.clone()),
        ("actions", all.clone().with_actions(two_kinds.clone())?),
        (
            "no match",
            all.clone().with_actions(vec![Code::new("gone")?])?,
        ),
        ("token", all.clone().with_via(token)),
        ("unused token", all.clone().with_via(unused)),
        (
            "own session, no match",
            all.clone().with_via(ViaFilter::OwnSession),
        ),
        ("object", all.clone().with_target_id(note)),
        (
            "every filter",
            all.with_actions(two_kinds)?
                .with_via(token)
                .with_target_id(note),
        ),
    ])
}

fn nodes<'a>(plan: &'a Value, found: &mut Vec<&'a Value>) {
    found.push(plan);
    for child in plan["Plans"].as_array().into_iter().flatten() {
        nodes(child, found);
    }
}

/// The one scan of the entries is a walk along the primary key between both bounds.
fn assert_walks_the_primary_key(plan: &Value, case: &str) {
    let mut found = Vec::new();
    nodes(plan, &mut found);
    assert!(
        !found.iter().any(|node| node["Node Type"]
            .as_str()
            .is_some_and(|kind| kind.contains("Sort"))),
        "{case}: {plan:#}"
    );
    let scans: Vec<_> = found
        .iter()
        .filter(|node| node["Relation Name"] == "baukit_activity_entries")
        .collect();
    assert_eq!(scans.len(), 1, "{case}: {plan:#}");
    for scan in scans {
        assert_eq!(scan["Index Name"], "baukit_activity_entries_pkey", "{case}");
        assert_eq!(scan["Scan Direction"], "Backward", "{case}");
        let condition = scan["Index Cond"].as_str().unwrap_or_default();
        for part in ["feed = ", "id >= ", "id < "] {
            assert!(condition.contains(part), "{case}: {condition}");
        }
    }
}

/// The values of `page_statement` in the order it binds them.
fn arguments(owner: FeedOwner, query: &PageQuery<'_>) -> Result<String, Box<dyn Error>> {
    let filter = query.filter;
    let mut values = vec![
        owner.kind().to_owned(),
        owner.id().to_string(),
        query.first.to_string(),
        query.end.to_string(),
    ];
    if !filter.actions.is_empty() {
        let codes: Vec<_> = filter.actions.iter().map(Code::as_str).collect();
        values.push(format!("{{{}}}", codes.join(",")));
    }
    if let Some(ViaFilter::Credential(id)) = filter.via {
        values.push(id.to_string());
    }
    values.extend(filter.target_id.map(|id| id.to_string()));
    values.push(query.fetch_limit()?.to_string());
    Ok(format!("'{}'", values.join("', '")))
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_page_walks_the_primary_key_also_with_a_generic_plan() -> Result<(), Box<dyn Error>> {
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let container = baukit_test::start_postgres_with_migrations(migrations).await?;
    let pool = PgPool::connect(container.connection_url()).await?;
    fill(&pool).await?;
    let page = PageParams::new(None, None)?;
    let mut connection = pool.acquire().await?;

    for owner in [owner(1), owner(2), owner(OWNERS + 1)] {
        for (name, filter) in filters()? {
            let query = PageQuery::new(owner, &filter, &page)?;
            let statement = page_statement(owner, &query)?;
            let arguments = arguments(owner, &query)?;
            for mode in ["auto", "force_generic_plan"] {
                let prepare = format!(
                    "{BEGIN_LIST}; SET LOCAL plan_cache_mode = {mode}; PREPARE page AS {}",
                    statement.sql().as_str()
                );
                sqlx::raw_sql(AssertSqlSafe(prepare))
                    .execute(&mut *connection)
                    .await?;
                for run in 1..=RUNS {
                    let explain =
                        format!("EXPLAIN (ANALYZE, FORMAT JSON) EXECUTE page ({arguments})");
                    let row = sqlx::raw_sql(AssertSqlSafe(explain))
                        .fetch_one(&mut *connection)
                        .await?;
                    let plan: Value = row.try_get(0)?;
                    let case = format!("{owner:?} {name} {mode} run {run}");
                    assert_walks_the_primary_key(&plan[0]["Plan"], &case);
                }
                sqlx::raw_sql("COMMIT; DEALLOCATE page")
                    .execute(&mut *connection)
                    .await?;
            }
        }
    }
    Ok(())
}
