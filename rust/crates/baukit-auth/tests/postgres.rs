#![cfg(test)]
use std::{collections::BTreeSet, error::Error, num::NonZeroU32, sync::Arc, time::Duration};

use baukit_auth::{
    ApiTokenError, ApiTokenPolicyRejection, ApiTokenService, ApiTokenStore, ApiTokenVerifier,
    AuthState, IdentityVerifier, MAX_LISTED_API_TOKENS, NewApiToken, PostgresApiTokenStore,
    Principal, VerificationError, erase_owner_api_tokens, insert_api_token,
    purge_inactive_api_tokens,
};
use baukit_test::PostgresTestContainer;
use jiff::{SignedDuration, Timestamp};
use sqlx::PgPool;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;

const ACTIVE_LIMIT: NonZeroU32 = NonZeroU32::new(3).expect("three is not zero");
const CONCURRENT_ISSUES: usize = 10;
const CONCURRENT_TOUCHES: i64 = 32;
const HELD_ROW_LIMIT: Duration = Duration::from_secs(20);
const PURGE_BATCH: NonZeroU32 = NonZeroU32::new(1).expect("one is not zero");

struct RejectingVerifier;

impl IdentityVerifier for RejectingVerifier {
    fn verify(
        &self,
        _token: &str,
    ) -> impl Future<Output = Result<Principal, VerificationError>> + Send {
        std::future::ready(Err(VerificationError::InvalidSignature))
    }
}

fn instant() -> Timestamp {
    jiff::tz::TimeZone::UTC
        .to_timestamp(jiff::civil::datetime(2026, 9, 27, 12, 0, 0, 0))
        .expect("valid test instant")
}

use crate::merged;
use merged::migrations;

async fn fixture() -> Result<(PostgresTestContainer, PgPool), TestError> {
    let migrations = migrations()?;
    let fixture = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = PgPool::connect(fixture.connection_url()).await?;
    sqlx::raw_sql(
        "CREATE TABLE owners (id UUID PRIMARY KEY);
         ALTER TABLE api_tokens
             ADD CONSTRAINT api_tokens_owner_fk
             FOREIGN KEY (owner_id) REFERENCES owners (id) ON DELETE CASCADE;",
    )
    .execute(&pool)
    .await?;
    Ok((fixture, pool))
}

fn request(name: impl Into<String>, now: Timestamp) -> NewApiToken {
    let expires_at = now + SignedDuration::from_hours(24 * 90);
    NewApiToken::new(name, ["records:read"], expires_at)
}

async fn owner(pool: &PgPool) -> Result<Uuid, TestError> {
    let owner_id = Uuid::now_v7();
    sqlx::query("INSERT INTO owners (id) VALUES ($1)")
        .bind(owner_id)
        .execute(pool)
        .await?;
    Ok(owner_id)
}

async fn token_count(pool: &PgPool) -> Result<i64, TestError> {
    Ok(sqlx::query_scalar("SELECT count(*) FROM api_tokens")
        .fetch_one(pool)
        .await?)
}

fn service(pool: &PgPool) -> ApiTokenService<PostgresApiTokenStore> {
    ApiTokenService::new(Arc::new(PostgresApiTokenStore::new(pool.clone())))
}

fn limit_rejection() -> Result<ApiTokenPolicyRejection, TestError> {
    Ok(ApiTokenPolicyRejection::new("api_tokens_active_limit")?
        .with_detail("maximum", ACTIVE_LIMIT.get())?)
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_token_and_its_grants_commit_together_or_not_at_all() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let tokens = service(&pool);
    let owner_id = owner(&pool).await?;
    let grants = BTreeSet::from(["records:read".to_owned(), "records:write".to_owned()]);

    let issued = tokens
        .issue(
            owner_id,
            NewApiToken {
                grants: grants.clone(),
                ..request("Deploy", Timestamp::now())
            },
        )
        .await?;
    assert_eq!(issued.token.grants, grants);
    let listed = tokens.list_for_owner(owner_id).await?;
    assert_eq!(listed, vec![issued.token.clone()]);

    let verifier = ApiTokenVerifier::new(tokens.clone(), Arc::new(RejectingVerifier));
    let principal = verifier.verify(&issued.secret).await?;
    assert_eq!(principal.grants(), Some(&grants));
    assert_eq!(principal.subject(), owner_id.to_string());

    sqlx::query(
        "ALTER TABLE api_tokens ADD CONSTRAINT product_known_grants
         CHECK (grants <@ ARRAY['records:read', 'records:write']::TEXT[])",
    )
    .execute(&pool)
    .await?;
    let rejected = tokens
        .issue_at(
            owner_id,
            NewApiToken {
                grants: BTreeSet::from(["records:delete".to_owned()]),
                ..request("Unknown grant", instant())
            },
            instant(),
        )
        .await;
    assert!(matches!(rejected, Err(ApiTokenError::Storage(_))));

    let orphan = tokens
        .issue_at(Uuid::now_v7(), request("No owner", instant()), instant())
        .await;
    assert!(matches!(orphan, Err(ApiTokenError::Storage(_))));
    assert_eq!(token_count(&pool).await?, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn the_active_token_limit_holds_under_concurrent_issue() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let rejection = limit_rejection()?;
    let store = PostgresApiTokenStore::new(pool.clone())
        .with_active_token_limit(ACTIVE_LIMIT, rejection.clone());
    let tokens = ApiTokenService::new(Arc::new(store));
    let owner_id = owner(&pool).await?;

    let expired = tokens
        .issue_at(
            owner_id,
            NewApiToken {
                expires_at: instant() + SignedDuration::from_mins(1),
                ..request("Old", instant())
            },
            instant(),
        )
        .await?;
    let later = instant() + SignedDuration::from_hours(1);
    assert!(!expired.token.is_active_at(later));

    let attempts = (0..CONCURRENT_ISSUES).map(|index| {
        let tokens = tokens.clone();
        tokio::spawn(async move {
            tokens
                .issue_at(owner_id, request(format!("Token {index}"), later), later)
                .await
        })
    });
    let mut issued = 0;
    for attempt in attempts.collect::<Vec<_>>() {
        match attempt.await? {
            Ok(_) => issued += 1,
            Err(ApiTokenError::PolicyRejected(actual)) => assert_eq!(actual, rejection),
            Err(error) => return Err(error.into()),
        }
    }

    assert_eq!(issued, ACTIVE_LIMIT.get());
    assert_eq!(token_count(&pool).await?, i64::from(ACTIVE_LIMIT.get()) + 1);

    let other_owner = owner(&pool).await?;
    tokens
        .issue_at(other_owner, request("Separate owner", later), later)
        .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_revoked_token_stops_authenticating_and_only_its_owner_can_revoke_it()
-> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let tokens = service(&pool);
    let owner_id = owner(&pool).await?;
    let stranger = owner(&pool).await?;
    let issued = tokens
        .issue_at(owner_id, request("CLI", instant()), instant())
        .await?;

    let foreign = tokens.revoke_at(stranger, issued.token.id, instant()).await;
    assert!(matches!(foreign, Err(ApiTokenError::NotFound)));
    tokens.verify_at(&issued.secret, instant()).await?;

    let revoked_at = instant() + SignedDuration::from_mins(5);
    tokens
        .revoke_at(owner_id, issued.token.id, revoked_at)
        .await?;
    let verified = tokens.verify_at(&issued.secret, revoked_at).await;
    assert!(matches!(verified, Err(ApiTokenError::Invalid)));
    let again = tokens
        .revoke_at(owner_id, issued.token.id, revoked_at)
        .await;
    assert!(matches!(again, Err(ApiTokenError::NotFound)));

    let listed = tokens.list_for_owner(owner_id).await?;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].revoked_at, Some(revoked_at));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_list_is_bounded_and_begins_with_the_active_tokens() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let tokens = service(&pool);
    let owner_id = owner(&pool).await?;
    let active = tokens
        .issue(owner_id, request("Oldest", Timestamp::now()))
        .await?;
    sqlx::query(
        "INSERT INTO api_tokens
             (id, owner_id, name, token_hash, token_prefix, created_at, expires_at, revoked_at)
         SELECT gen_random_uuid(), $1, 'old', sha256(slot::TEXT::BYTEA), 'bk_old',
                now() + INTERVAL '1 minute', now() + INTERVAL '1 day', now()
         FROM generate_series(1, $2) AS slot",
    )
    .bind(owner_id)
    .bind(i64::try_from(MAX_LISTED_API_TOKENS)?)
    .execute(&pool)
    .await?;

    let listed = tokens.list_for_owner(owner_id).await?;
    assert_eq!(listed.len(), MAX_LISTED_API_TOKENS);
    assert_eq!(listed[0], active.token);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_expired_token_is_reported_and_its_last_use_is_left_alone() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let tokens = service(&pool);
    let owner_id = owner(&pool).await?;
    let expires_at = instant() + SignedDuration::from_hours(1);
    let issued = tokens
        .issue_at(
            owner_id,
            NewApiToken::new("Short", ["records:read"], expires_at),
            instant(),
        )
        .await?;

    let used_at = instant() + SignedDuration::from_mins(30);
    tokens.verify_at(&issued.secret, used_at).await?;
    let expired = tokens.verify_at(&issued.secret, expires_at).await;
    assert!(matches!(expired, Err(ApiTokenError::Expired)));

    let listed = tokens.list_for_owner(owner_id).await?;
    assert_eq!(listed[0].last_used_at, Some(used_at));
    assert_eq!(listed[0].expires_at, Some(expires_at));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn erasing_an_owner_erases_only_their_tokens() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let tokens = service(&pool);
    let cascaded = owner(&pool).await?;
    let erased = owner(&pool).await?;
    let kept = owner(&pool).await?;
    for owner_id in [cascaded, erased, erased, kept] {
        tokens
            .issue_at(owner_id, request("Token", instant()), instant())
            .await?;
    }

    sqlx::query("DELETE FROM owners WHERE id = $1")
        .bind(cascaded)
        .execute(&pool)
        .await?;
    assert!(tokens.list_for_owner(cascaded).await?.is_empty());

    let mut transaction = pool.begin().await?;
    assert_eq!(erase_owner_api_tokens(&mut *transaction, erased).await?, 2);
    transaction.commit().await?;
    assert!(tokens.list_for_owner(erased).await?.is_empty());
    assert_eq!(tokens.list_for_owner(kept).await?.len(), 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn last_use_never_moves_back_and_never_waits_for_a_held_row() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let store = Arc::new(PostgresApiTokenStore::new(pool.clone()));
    let tokens = ApiTokenService::new(Arc::<PostgresApiTokenStore>::clone(&store));
    let owner_id = owner(&pool).await?;
    let issued = tokens
        .issue_at(owner_id, request("Busy", instant()), instant())
        .await?;
    let token_id = issued.token.id;
    let last_used = async || -> Result<Option<Timestamp>, TestError> {
        Ok(tokens.list_for_owner(owner_id).await?[0].last_used_at)
    };

    let earlier = instant() + SignedDuration::from_secs(CONCURRENT_TOUCHES / 2);
    store.touch_last_used(token_id, earlier).await?;
    let offsets = (0..CONCURRENT_TOUCHES).map(|offset| (offset * 7) % CONCURRENT_TOUCHES);
    let touches = offsets
        .map(|offset| {
            let store = Arc::clone(&store);
            tokio::spawn(async move {
                store
                    .touch_last_used(token_id, instant() + SignedDuration::from_secs(offset))
                    .await
            })
        })
        .collect::<Vec<_>>();
    for touch in touches {
        touch.await??;
    }
    assert!(last_used().await? >= Some(earlier));

    let latest = instant() + SignedDuration::from_secs(CONCURRENT_TOUCHES);
    store.touch_last_used(token_id, latest).await?;
    assert_eq!(last_used().await?, Some(latest));
    store.touch_last_used(token_id, instant()).await?;
    assert_eq!(last_used().await?, Some(latest));

    let mut held = pool.begin().await?;
    sqlx::query("SELECT 1 FROM api_tokens WHERE id = $1 FOR SHARE")
        .bind(token_id)
        .execute(&mut *held)
        .await?;
    let later = latest + SignedDuration::from_secs(1);
    tokio::time::timeout(HELD_ROW_LIMIT, store.touch_last_used(token_id, later)).await??;
    assert_eq!(last_used().await?, Some(latest));
    held.commit().await?;
    store.touch_last_used(token_id, later).await?;
    assert_eq!(last_used().await?, Some(later));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn purge_removes_only_tokens_inactive_before_the_cutoff() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let tokens = service(&pool);
    let owner_id = owner(&pool).await?;
    let issue = |name: &'static str, expires_at: Timestamp| {
        let tokens = tokens.clone();
        async move {
            let request = NewApiToken::new(name, ["records:read"], expires_at);
            tokens.issue_at(owner_id, request, instant()).await
        }
    };
    let cutoff = instant() + SignedDuration::from_hours(24 * 30);
    let after_cutoff = cutoff + SignedDuration::from_hours(24);
    let active = issue("Active", after_cutoff).await?;
    sqlx::query("UPDATE api_tokens SET expires_at = NULL WHERE id = $1")
        .bind(active.token.id)
        .execute(&pool)
        .await?;
    let expired_long_ago = issue("Expired", instant() + SignedDuration::from_hours(24)).await?;
    let expires_after_cutoff = issue("Expiring", after_cutoff).await?;
    let revoked_long_ago = issue("Revoked", after_cutoff).await?;
    let revoked_recently = issue("Recently revoked", after_cutoff).await?;
    tokens
        .revoke_at(owner_id, revoked_long_ago.token.id, instant())
        .await?;
    tokens
        .revoke_at(owner_id, revoked_recently.token.id, cutoff)
        .await?;

    let mut purged = 0;
    loop {
        let deleted = purge_inactive_api_tokens(&pool, cutoff, PURGE_BATCH).await?;
        purged += deleted;
        if deleted < u64::from(PURGE_BATCH.get()) {
            break;
        }
    }

    assert_eq!(purged, 2);
    let remaining = tokens
        .list_for_owner(owner_id)
        .await?
        .into_iter()
        .map(|token| token.id)
        .collect::<BTreeSet<_>>();
    assert_eq!(
        remaining,
        BTreeSet::from([
            active.token.id,
            expires_after_cutoff.token.id,
            revoked_recently.token.id
        ])
    );
    assert!(!remaining.contains(&expired_long_ago.token.id));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_caller_owned_transaction_can_roll_back_a_prepared_token() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let tokens = service(&pool);
    let owner_id = owner(&pool).await?;
    let (prepared, generated) = tokens.prepare(owner_id, request("Rollback", Timestamp::now()))?;
    let store = PostgresApiTokenStore::new(pool.clone());
    let mut invalid_name = prepared.record().clone();
    invalid_name.name.clear();
    let mut invalid_grants = prepared.record().clone();
    invalid_grants.grants = BTreeSet::from(["invalid scope".to_owned()]);
    let mut invalid_expiry = prepared.record().clone();
    invalid_expiry.expires_at = invalid_expiry.created_at;
    for (invalid, expected) in [
        (invalid_name, ApiTokenError::InvalidName),
        (invalid_grants, ApiTokenError::InvalidGrants),
        (invalid_expiry, ApiTokenError::InvalidExpiry),
    ] {
        let refused = store.create(invalid).await.expect_err("invalid token");
        assert_eq!(
            refused.source().map(ToString::to_string),
            Some(expected.to_string())
        );
    }
    assert_eq!(token_count(&pool).await?, 0);
    let mut transaction = pool.begin().await?;
    let record = prepared.record();
    let inserted = insert_api_token(&mut *transaction, &prepared).await?;
    assert_eq!(inserted.id, record.id);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM api_tokens WHERE id = $1")
        .bind(record.id)
        .fetch_one(&mut *transaction)
        .await?;
    assert_eq!(count, 1);
    assert_eq!(token_count(&pool).await?, 0);
    transaction.rollback().await?;
    assert_eq!(token_count(&pool).await?, 0);
    assert!(matches!(
        tokens.verify(generated.secret()).await,
        Err(ApiTokenError::Invalid)
    ));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_caller_owned_transaction_commits_a_verifiable_token() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let tokens = service(&pool);
    let owner_id = owner(&pool).await?;
    let mut transaction = pool.begin().await?;
    sqlx::query("SELECT id FROM owners WHERE id = $1 FOR UPDATE")
        .bind(owner_id)
        .execute(&mut *transaction)
        .await?;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM api_tokens WHERE owner_id = $1")
        .bind(owner_id)
        .fetch_one(&mut *transaction)
        .await?;
    assert_eq!(count, 0);
    let (prepared, generated) =
        tokens.prepare_at(owner_id, request("  Commit  ", instant()), instant())?;
    let record = prepared.record();
    let inserted = insert_api_token(&mut *transaction, &prepared).await?;
    transaction.commit().await?;
    let verified = tokens
        .verify_at(&generated.into_secret(), instant())
        .await?;
    assert_eq!(verified, inserted);
    assert_eq!(verified.name, "Commit");
    assert_eq!(verified.grants, BTreeSet::from(["records:read".to_owned()]));
    assert_eq!(verified.expires_at, Some(record.expires_at));
    assert_eq!(token_count(&pool).await?, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_closed_postgres_pool_returns_503_without_an_oauth_challenge() -> Result<(), TestError> {
    use axum::{
        Router,
        body::{Body, to_bytes},
        http::{Request, StatusCode, header},
        routing::get,
    };
    use tower::ServiceExt as _;

    let (_container, pool) = fixture().await?;
    let tokens = service(&pool);
    let owner_id = owner(&pool).await?;
    let issued = tokens
        .issue(owner_id, request("Automation", Timestamp::now()))
        .await?;
    let auth = AuthState::new(ApiTokenVerifier::new(tokens, Arc::new(RejectingVerifier)));
    let app = Router::new()
        .route("/", get(|_: Principal| async { StatusCode::NO_CONTENT }))
        .with_state(auth);
    let request = || {
        Request::builder()
            .header(header::AUTHORIZATION, format!("Bearer {}", issued.secret))
            .body(Body::empty())
            .expect("request")
    };
    assert_eq!(
        app.clone().oneshot(request()).await?.status(),
        StatusCode::NO_CONTENT
    );
    pool.close().await;
    let response = app.oneshot(request()).await?;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(response.headers()[header::RETRY_AFTER], "5");
    assert!(!response.headers().contains_key(header::WWW_AUTHENTICATE));
    let body = to_bytes(response.into_body(), usize::MAX).await?;
    let body: serde_json::Value = serde_json::from_slice(&body)?;
    assert_eq!(body["error"]["code"], "unavailable");
    assert!(!body.to_string().contains(&issued.secret));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_purge_keeps_its_limit_under_a_nested_loop() -> Result<(), TestError> {
    let (container, pool) = fixture().await?;
    let tokens = service(&pool);
    let owner_id = owner(&pool).await?;
    for name in ["First", "Second", "Third"] {
        let token = tokens
            .issue_at(owner_id, request(name, instant()), instant())
            .await?;
        tokens
            .revoke_at(owner_id, token.token.id, instant())
            .await?;
    }
    let options = baukit_test::nested_loop_connect_options(container.connection_url())?;
    let nested = PgPool::connect_with(options).await?;
    let cutoff = instant() + SignedDuration::from_hours(1);
    for expected in [1, 1, 1, 0] {
        assert_eq!(
            purge_inactive_api_tokens(&nested, cutoff, PURGE_BATCH).await?,
            expected
        );
    }
    Ok(())
}
