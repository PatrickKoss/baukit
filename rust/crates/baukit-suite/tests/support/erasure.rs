use super::*;
use axum::response::IntoResponse as _;
use baukit_erasure::{
    ErasureError, ErasureOutcome, ErasureService, ErasureState, IdentityRetention,
    PostgresErasureStore, ProductErasure,
};
use jiff::SignedDuration;
use jiff::Timestamp;
use sqlx::PgConnection;

const SUBJECT: &str = "stable-provider-subject";
const LINKED_SUBJECT: &str = "linked-provider-subject";
const FIRST_KEY: &str = "suite-first-erasure-01";
const NEW_KEY: &str = "suite-new-erasure-key-01";

struct SubjectOwners(PgPool);

impl SuiteErasureOwnerLookup for SubjectOwners {
    async fn owner(&self, subject: &str) -> Result<Option<Uuid>, sqlx::Error> {
        sqlx::query_scalar("SELECT id FROM users WHERE subject = $1")
            .bind(subject)
            .fetch_optional(&self.0)
            .await
    }

    async fn owner_in_transaction(
        &self,
        connection: &mut PgConnection,
        subject: &str,
    ) -> Result<Option<Uuid>, sqlx::Error> {
        sqlx::query_scalar("SELECT id FROM users WHERE subject = $1")
            .bind(subject)
            .fetch_optional(connection)
            .await
    }

    async fn lock_owner_in_transaction(
        &self,
        connection: &mut PgConnection,
        owner: Uuid,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("SELECT id FROM users WHERE id = $1 FOR UPDATE")
            .bind(owner)
            .execute(connection)
            .await?;
        Ok(())
    }
}

struct SubjectDeletion;

impl ProductErasure for SubjectDeletion {
    async fn erase(
        &self,
        work: &mut baukit_erasure::PgUnitOfWork,
        subject: &str,
    ) -> Result<(), sqlx::Error> {
        let connection = work.connection();
        sqlx::query("DELETE FROM users WHERE subject = $1")
            .bind(subject)
            .execute(connection)
            .await?;
        Ok(())
    }

    async fn further_subjects(
        &self,
        _work: &mut baukit_erasure::PgUnitOfWork,
        _subject: &str,
    ) -> Result<Vec<String>, sqlx::Error> {
        Ok(vec![LINKED_SUBJECT.to_owned()])
    }
}

type SubjectErasure = PostgresSuiteErasure<SubjectOwners, SubjectDeletion>;

struct RecordingNotifier {
    inner: SuiteErasureNotificationService<SubjectErasure, SuiteDeliveryService>,
    subjects: Mutex<Vec<String>>,
}

impl SuiteErasureNotifier for RecordingNotifier {
    async fn notify_before_erasure(&self, subject: &str) {
        self.subjects
            .lock()
            .expect("notifier calls")
            .push(subject.to_owned());
        self.inner.notify_before_erasure(subject).await;
    }
}

struct Fixture {
    db: common::TestDatabase,
    peer: ScriptedWebhookReceiver,
    service: ErasureService<baukit_erasure::NoAccountDeleter>,
    adapter: Arc<SubjectErasure>,
    links: SuiteLinkService,
    notifier: RecordingNotifier,
}

impl Fixture {
    async fn new() -> Result<Self, Box<dyn Error>> {
        let mut db = common::postgres_database().await?;
        db.pool.close().await;
        db.pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .acquire_timeout(std::time::Duration::from_secs(1))
            .connect(db._container.connection_url())
            .await?;
        for migration in [
            baukit_erasure::POSTGRES_MIGRATION_SQL,
            baukit_erasure::POSTGRES_REONBOARDING_MIGRATION_SQL,
            baukit_credential_vault::managed::DATA_KEYS_MIGRATION_SQL,
            baukit_erasure::POSTGRES_HASH_KEYS_MIGRATION_SQL,
            baukit_erasure::POSTGRES_SUBJECT_KEY_INDEX_MIGRATION_SQL,
            baukit_erasure::POSTGRES_SUBJECT_KEYS_MIGRATION_SQL,
            "ALTER TABLE users ADD COLUMN subject TEXT UNIQUE",
        ] {
            sqlx::raw_sql(migration).execute(&db.pool).await?;
        }
        let peer = ScriptedWebhookReceiver::start().await?;
        let port = Url::parse(&peer.url("/"))?.port().ok_or("peer port")?;
        let context = make_context(&db.pool, registry("alpha", "beta", 12340, port));
        let adapter = Arc::new(PostgresSuiteErasure::new(
            PostgresSuiteLinkStore::new(db.pool.clone()),
            Arc::new(SubjectOwners(db.pool.clone())),
            Arc::new(SubjectDeletion),
        ));
        let notifier = RecordingNotifier {
            inner: SuiteErasureNotificationService::new(
                Arc::<SubjectErasure>::clone(&adapter),
                Arc::new(SuiteDeliveryService::new(Arc::clone(&context))),
            ),
            subjects: Mutex::new(Vec::new()),
        };
        let service = ErasureService::new(
            PostgresErasureStore::new(
                db.pool.clone(),
                baukit_erasure::test_support::started_hash_keys(&db.pool).await?,
            ),
            IdentityRetention::<baukit_erasure::NoAccountDeleter>::Retain,
        )?;
        Ok(Self {
            db,
            peer,
            service,
            adapter,
            links: SuiteLinkService::new(context),
            notifier,
        })
    }

    async fn onboard(
        &self,
        subject: &str,
        authenticated_at: Option<Timestamp>,
    ) -> Result<SuiteLink, Box<dyn Error>> {
        let owner = Uuid::now_v7();
        let mut transaction = self.db.pool.begin().await?;
        self.service
            .store()
            .guard_subject(&mut transaction, subject, authenticated_at)
            .await?;
        sqlx::query(
            "INSERT INTO users(id,email,username,display_name,subject) VALUES($1,$2,$3,$3,$4)",
        )
        .bind(owner)
        .bind(format!("{owner}@example.test"))
        .bind(owner.to_string())
        .bind(subject)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(exchange_link(&self.links, owner, None, None).await?.0)
    }

    async fn erase(
        &self,
        subject: &str,
        authenticated_at: Option<Timestamp>,
        key: &str,
    ) -> Result<ErasureOutcome, ErasureError> {
        erase_with_suite(
            &self.service,
            &self.notifier,
            subject,
            authenticated_at,
            key,
            self.adapter.as_ref(),
        )
        .await
    }

    async fn reonboard(&self) -> Result<(ErasureOutcome, SuiteLink, Timestamp), Box<dyn Error>> {
        let original = self.onboard(SUBJECT, None).await?;
        self.peer.push_response(ScriptedWebhookResponse::new(200));
        let receipt = self.erase(SUBJECT, None, FIRST_KEY).await?;
        assert_eq!(receipt.status, ErasureState::Completed);
        assert_eq!(
            *self.notifier.subjects.lock().expect("notifier calls"),
            [SUBJECT]
        );
        assert_eq!(self.peer.calls(), 1);
        let login: jiff_sqlx::Timestamp = sqlx::query_scalar("SELECT clock_timestamp()")
            .fetch_one(&self.db.pool)
            .await?;
        let login = login.to_jiff();
        let new_link = self.onboard(SUBJECT, Some(login)).await?;
        assert_ne!(original.user_id, new_link.user_id);
        assert_ne!(original.id, new_link.id);
        self.notifier
            .subjects
            .lock()
            .expect("notifier calls")
            .clear();
        Ok((receipt, new_link, login))
    }

    async fn assert_untouched(&self, link: &SuiteLink, expected_peer_calls: usize) -> TestResult {
        assert!(
            self.notifier
                .subjects
                .lock()
                .expect("notifier calls")
                .is_empty()
        );
        assert_eq!(self.peer.calls(), expected_peer_calls);
        let current = self.links.get(link.user_id, link.id).await?;
        assert_eq!(current.status, LinkStatus::Active);
        assert_eq!(current.revoked_at, None);
        assert_eq!(current.updated_at, link.updated_at);
        let owner: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE id = $1")
            .bind(link.user_id)
            .fetch_one(&self.db.pool)
            .await?;
        assert_eq!(owner, link.user_id);
        Ok(())
    }
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn old_key_replay_after_reonboarding_does_not_notify_or_revoke_new_links() -> TestResult {
    let fixture = Fixture::new().await?;
    let (receipt, link, login) = fixture.reonboard().await?;
    assert_eq!(
        fixture.erase(SUBJECT, Some(login), FIRST_KEY).await?,
        receipt
    );
    fixture.assert_untouched(&link, 1).await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn fenced_login_after_reonboarding_does_not_notify_or_revoke_new_links() -> TestResult {
    let fixture = Fixture::new().await?;
    let (_, link, _) = fixture.reonboard().await?;
    let erased_at: jiff_sqlx::Timestamp =
        sqlx::query_scalar("SELECT erased_at FROM erasure_fences WHERE subject_hash = ANY($1)")
            .bind(fixture.service.store().subject_hashes(SUBJECT).await?)
            .fetch_one(&fixture.db.pool)
            .await?;
    let erased_at = erased_at.to_jiff();
    let old_login = erased_at - SignedDuration::from_secs(1);
    assert!(matches!(
        fixture.erase(SUBJECT, Some(old_login), NEW_KEY).await,
        Err(ErasureError::ProfileErased)
    ));
    fixture.assert_untouched(&link, 1).await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn invalid_key_does_not_notify_or_revoke_links() -> TestResult {
    let fixture = Fixture::new().await?;
    let link = fixture.onboard(SUBJECT, None).await?;
    assert!(matches!(
        fixture.erase(SUBJECT, None, "short").await,
        Err(ErasureError::InvalidKey)
    ));
    fixture.assert_untouched(&link, 0).await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_key_of_another_subject_erases_like_an_unused_one() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture
        .service
        .erase("other-subject", None, FIRST_KEY, fixture.adapter.as_ref())
        .await?;
    fixture.onboard(SUBJECT, None).await?;
    fixture
        .peer
        .push_response(ScriptedWebhookResponse::new(200));
    let receipt = fixture.erase(SUBJECT, None, FIRST_KEY).await?;
    assert_eq!(receipt.status, ErasureState::Completed);
    assert_eq!(
        *fixture.notifier.subjects.lock().expect("notifier calls"),
        [SUBJECT]
    );
    assert_eq!(fixture.peer.calls(), 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn first_erasure_notifies_once_and_deletes_the_current_profile_and_links() -> TestResult {
    let fixture = Fixture::new().await?;
    let link = fixture.onboard(SUBJECT, None).await?;
    fixture
        .peer
        .push_response(ScriptedWebhookResponse::new(200));
    let receipt = fixture.erase(SUBJECT, None, FIRST_KEY).await?;
    assert_eq!(receipt.status, ErasureState::Completed);
    assert_eq!(
        *fixture.notifier.subjects.lock().expect("notifier calls"),
        [SUBJECT]
    );
    assert_eq!(fixture.peer.calls(), 1);
    assert!(
        fixture.peer.received_requests()[0]
            .uri()
            .path()
            .ends_with(&format!("/suite/links/{}/revoke", link.remote_link_id))
    );
    let remaining: (i64, i64) = sqlx::query_as("SELECT (SELECT count(*) FROM users WHERE subject=$1), (SELECT count(*) FROM suite_links WHERE user_id=$2)")
        .bind(SUBJECT).bind(link.user_id).fetch_one(&fixture.db.pool).await?;
    assert_eq!(remaining, (0, 0));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_linked_login_of_the_product_cannot_bring_the_profile_back() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture.onboard(SUBJECT, None).await?;
    fixture
        .peer
        .push_response(ScriptedWebhookResponse::new(200));
    fixture.erase(SUBJECT, None, FIRST_KEY).await?;
    let mut transaction = fixture.db.pool.begin().await?;
    let guarded = fixture
        .service
        .store()
        .guard_subject(&mut transaction, LINKED_SUBJECT, None)
        .await;
    assert!(matches!(guarded, Err(ErasureError::ProfileErased)));
    Ok(())
}

fn causes(capture: &baukit_test::TraceCapture, cause: &str) -> Vec<String> {
    let lines = capture.log_lines();
    lines
        .iter()
        .map(ToString::to_string)
        .filter(|line| line.contains(cause))
        .collect()
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_revoke_that_fails_before_the_erasure_logs_its_cause_once() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture.onboard(SUBJECT, None).await?;
    sqlx::query("UPDATE suite_links SET secret_ciphertext = 'broken'")
        .execute(&fixture.db.pool)
        .await?;
    let capture = baukit_test::TraceCapture::install();

    let receipt = fixture.erase(SUBJECT, None, FIRST_KEY).await?;

    assert_eq!(receipt.status, ErasureState::Completed);
    let failures = causes(&capture, "suite credentials could not be processed");
    assert_eq!(failures.len(), 1, "{failures:#?}");
    assert!(
        failures[0].contains("Suite erasure revoke failed"),
        "{failures:#?}"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_product_that_cannot_erase_logs_no_value_of_a_row() -> TestResult {
    const VALUE: &str = "a private note";
    let fixture = Fixture::new().await?;
    fixture.onboard(SUBJECT, None).await?;
    fixture
        .peer
        .push_response(ScriptedWebhookResponse::new(200));
    sqlx::raw_sql(
        "CREATE FUNCTION reject() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN PERFORM 'a private note'::text::uuid; RETURN OLD; END $$; \
         CREATE TRIGGER reject BEFORE DELETE ON users FOR EACH ROW EXECUTE FUNCTION reject()",
    )
    .execute(&fixture.db.pool)
    .await?;
    let capture = baukit_test::TraceCapture::install();

    let refused = fixture.erase(SUBJECT, None, FIRST_KEY).await;

    let error = refused.err().ok_or("the erasure passed the trigger")?;
    let response = baukit_http::ApiError::from(error).into_response();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let rejected = causes(&capture, "SQLSTATE 22P02");
    assert_eq!(rejected.len(), 1, "{rejected:#?}");
    let repeated = causes(&capture, VALUE);
    assert!(repeated.is_empty(), "{repeated:#?}");
    Ok(())
}
