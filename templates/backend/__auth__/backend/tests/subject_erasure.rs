//! Seeds one account in every table the data inventory erases, deletes the account, and searches
//! every column of the database for its subject and ids. A product that adds such a table adds a
//! row to `seed`.

use std::{error::Error, num::NonZeroU32, path::PathBuf, sync::Arc};

use baukit_auth::{
    NewApiToken, Principal,
    access::{Caller, Permission, Selection},
    client_grant::ManageUrl,
    credential_usage::Spend,
    pending_action::{NewPendingAction, PendingActionStore as _},
};
use baukit_core::{clock::SystemClock, error_text::error_without_values};
use baukit_data_subject::consent::{
    ConsentChange, ConsentDecision, ConsentSource, ConsentStore as _, PolicyVersion, Purpose,
};
use baukit_erasure::PostgresErasureStore;
{% if context.platform %}use baukit_suite::platform::{EntitlementSnapshot, PostgresEntitlementCache};
{% endif %}use baukit_test::{SeededSubject, assert_subject_erased};
use jiff::{SignedDuration, Timestamp};
use uuid::Uuid;

use crate::support::{browser_sessions, database, erasure, sessions};

use {{ context.app_crate }}_bin::product_pending_actions;
use {{ context.app_crate }}_bin::{audit_events, consent_store};
use {{ context.app_crate }}_bin::{product_credentials, profile_erasure};
use {{ context.app_crate }}_domain::Item;
use {{ context.app_crate }}_ports::ItemRepository as _;
use {{ context.app_crate }}_ports::pending_actions::DeleteItem;
use {{ context.app_crate }}_ports::permissions::ITEMS_DELETE;
use {{ context.app_crate }}_postgres::PostgresItemRepository;
use {{ context.app_crate }}_postgres::PostgresUserRepository;
use {{ context.app_crate }}_postgres::sync_owner_id;
use {{ context.app_crate }}_services::UserService;

const SUBJECT: &str = "erased-subject";
const ERASE_KEY: &str = "subject-erase-key-01";

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn no_column_holds_the_subject_after_the_account_is_erased() -> Result<(), Box<dyn Error>> {
    let fixture = erasure::erasure_fixture().await?;
    let store = fixture.erasure.service.store().clone();
    let pool = store.pool().clone();
    let user_id = seed(&store).await?.to_string();
    let owner_id = sync_owner_id(SUBJECT).to_string();
    let service = fixture
        .erasure
        .service
        .clone()
        .with_audit_events(audit_events(pool.clone())?);
    let product = profile_erasure(pool.clone())?;

    let owner = database::owner_pool(&fixture.container).await?;
    let kept = assert_subject_erased(
        &owner,
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../data-inventory.toml"),
        SeededSubject {
            subject: SUBJECT,
            user_ids: &[&user_id, &owner_id],
        },
        || async {
            service
                .erase(SUBJECT, None, ERASE_KEY, &product)
                .await
                .map(drop)
        },
    )
    .await;

    let mut tables: Vec<&str> = kept.iter().map(|kept| kept.rows.table.as_str()).collect();
    tables.sort_unstable();
    assert_eq!(tables, ["sync_purge_horizons", "sync_revisions"]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_failed_erasure_names_its_cause_and_no_value() -> Result<(), Box<dyn Error>> {
    let fixture = erasure::erasure_fixture().await?;
    let store = fixture.erasure.service.store().clone();
    seed(&store).await?;
    let product = profile_erasure(store.pool().clone())?;
    let owner = database::owner_pool(&fixture.container).await?;
    sqlx::raw_sql(
        "CREATE FUNCTION refuse_delete() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN RAISE EXCEPTION 'refused a private note' USING ERRCODE = '23503'; END $$",
    )
    .execute(&owner)
    .await?;

    for (table, cause) in [
        (
            "baukit_activity_feeds",
            "activity store failed: SQLSTATE 23503",
        ),
        ("consent_records", "consent store failed: SQLSTATE 23503"),
{% if context.platform %}        ("platform_entitlement_cache", "platform_unavailable"),
{% endif %}    ] {
        let refuse = format!(
            "CREATE TRIGGER refuse BEFORE DELETE ON {table} \
             FOR EACH STATEMENT EXECUTE FUNCTION refuse_delete()"
        );
        sqlx::raw_sql(sqlx::AssertSqlSafe(refuse))
            .execute(&owner)
            .await?;
        let refused = fixture
            .erasure
            .service
            .erase(SUBJECT, None, ERASE_KEY, &product)
            .await;
        let refused = refused.err().ok_or("the erasure deleted a refused row")?;
        assert_eq!(
            error_without_values(&refused),
            format!("erasure database operation failed: {cause}")
        );
        let allow = format!("DROP TRIGGER refuse ON {table}");
        sqlx::raw_sql(sqlx::AssertSqlSafe(allow))
            .execute(&owner)
            .await?;
    }
    Ok(())
}

/// Leaves an open question of `script` about the item.
async fn ask_to_delete(
    items: PostgresItemRepository,
    account: Uuid,
    script: &Caller,
    item_id: Uuid,
) -> Result<(), Box<dyn Error>> {
    let revision = items.revision(SUBJECT, item_id, Selection::EVERY).await?;
    let wanted = DeleteItem {
        item_id,
        revision: revision.ok_or("the item has a revision")?,
    };
    let question = NewPendingAction::new(
        account,
        script,
        DeleteItem::KIND,
        &[ITEMS_DELETE],
        serde_json::to_value(wanted)?,
    )?
    .about(&item_id.to_string());
    let manage_url = ManageUrl::new("https://app.example/settings/permissions")?;
    let actions = product_pending_actions(items, manage_url);
    sessions::system_writes(actions.store.ask(question)).await?;
    Ok(())
}

/// Returns the internal user id.
async fn seed(store: &PostgresErasureStore) -> Result<Uuid, Box<dyn Error>> {
    let pool = store.pool();
    let users = UserService::new(Arc::new(PostgresUserRepository::new(
        pool.clone(),
        store.clone(),
    )));
    let user = users.resolve_subject(SUBJECT, None).await?;
    let accounts = PostgresUserRepository::new(pool.clone(), store.clone());
    let credentials = product_credentials(pool, &accounts)?;
    let expires_at = Timestamp::now() + SignedDuration::from_hours(24);
    let token = NewApiToken::new("script", ["items:write", "items:delete"], expires_at)
        .with_ask_first(["items:delete"])
        .with_write_limit_per_day(NonZeroU32::MAX)
        .with_spend_limit_per_day(NonZeroU32::MAX);
    let token = credentials.tokens.issue(user.id, token).await?.token;
    let script = Caller::from_principal(&Principal::from_stored_api_token(SUBJECT, token));
    let agent = Principal::new(SUBJECT)
        .with_scopes(["items:read"])
        .with_client(
            "https://issuer.example",
            "https://agent.example/client.json",
        );
    credentials.grants.caller(user.id, &agent).await?;
    let items = PostgresItemRepository::new(pool.clone());
    let item = Item::new(Uuid::now_v7(), SUBJECT, "item")?;
    let created = sessions::system_writes(items.create(&sessions::caller(), item)).await?;
    let item = Item {
        name: "renamed by the script".to_owned(),
        ..created
    };
    let renamed = sessions::system_writes(items.update(&script, item)).await?;
    let renamed = renamed.ok_or("the script renames the item")?;
    ask_to_delete(items, user.id, &script, renamed.id).await?;
    let spend = Spend {
        operation_id: Uuid::now_v7(),
        units: 1,
    };
    let needed = [Permission::new("items:write")];
    let mut transaction = pool.begin().await?;
    script
        .reserve_spend(&mut transaction, user.id, &needed, spend, &SystemClock)
        .await?;
    transaction.commit().await?;
    let consent = ConsentChange {
        purpose: Purpose::new("analytics")?,
        decision: ConsentDecision::Granted,
        policy_version: PolicyVersion::new("2026-12")?,
        source: ConsentSource::User,
    };
    let consents = consent_store(pool.clone())?;
    sessions::system_writes(consents.record(SUBJECT, &[consent], Timestamp::now())).await?;
    browser_sessions::insert_data_key(pool).await?;
    browser_sessions::insert_session(pool, SUBJECT, expires_at).await?;
{% if context.platform %}    let entitlement = EntitlementSnapshot {
        subject: SUBJECT.to_owned(),
        product_id: "{{ context.app_crate }}".to_owned(),
        tier: "paid".to_owned(),
        features: vec!["export".to_owned()],
        revision: 1,
        valid_until: expires_at.as_second(),
        grace_until: None,
    };
    PostgresEntitlementCache::store_in_transaction(&entitlement, &mut *pool.acquire().await?)
        .await?;
{% endif %}    Ok(user.id)
}
