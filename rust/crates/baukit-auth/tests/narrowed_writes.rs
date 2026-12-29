//! Writes and jobs of a credential whose chosen notebooks change while they run.

use std::{collections::BTreeMap, sync::Arc};

use axum::{http::StatusCode, response::IntoResponse as _};
use baukit_audit::Via;
use baukit_auth::{
    access::{Caller, ChosenObjects, NeededPermissions, Permission, Touches},
    ask_first::AskFirstChange,
    chosen_objects::{CheckedObjects, ResourcesChange},
    client_grant::{
        ClientGrantChange, ClientGrantService, LimitChange, PostgresClientGrantStore, RecheckError,
        recheck_credential, recheck_credential_objects, recheck_started_job,
    },
    credential_usage::Spend,
};
use baukit_test::InMemorySelectableObjects;
use jiff::SignedDuration;
use sqlx::{PgPool, types::Json};
use uuid::Uuid;

use crate::credential_recheck::{
    FixedClock, PATIENCE, TestError, assistant, client_id_of, fixture, instant, owner,
    token_caller, wait_for_blocked_update,
};

const NOTEBOOK: &str = "notebook";
const NOTES_READ: Permission = Permission::new("notes:read").within(NOTEBOOK);
const NOTES_WRITE: Permission = Permission::new("notes:write").within(NOTEBOOK);
const NOTES: &[Permission] = &[NOTES_READ, NOTES_WRITE];

#[derive(Clone)]
struct Account {
    pool: PgPool,
    owner_id: Uuid,
    objects: Arc<InMemorySelectableObjects>,
    work: Uuid,
    diary: Uuid,
}

impl Account {
    async fn new(pool: &PgPool) -> Result<Self, TestError> {
        sqlx::raw_sql("ALTER TABLE notes ADD COLUMN IF NOT EXISTS notebook_id UUID")
            .execute(pool)
            .await?;
        let owner_id = owner(pool).await?;
        let objects = InMemorySelectableObjects::new();
        Ok(Self {
            pool: pool.clone(),
            owner_id,
            work: objects.insert(owner_id, NOTEBOOK, "Work"),
            diary: objects.insert(owner_id, NOTEBOOK, "Diary"),
            objects: Arc::new(objects),
        })
    }

    fn grants(&self) -> ClientGrantService<PostgresClientGrantStore, FixedClock> {
        let store = Arc::new(PostgresClientGrantStore::new(self.pool.clone()));
        ClientGrantService::new(store, &[NOTES_READ])
            .expect("read permissions")
            .with_chosen_objects(NOTES)
            .with_clock(FixedClock(instant()))
    }

    async fn choose(&self, id: Uuid, notebooks: &[Uuid]) -> Result<(), TestError> {
        let wanted = BTreeMap::from([(NOTEBOOK.to_owned(), notebooks.to_vec())]);
        let checked = CheckedObjects::check(&*self.objects, self.owner_id, wanted).await?;
        self.change(id, ResourcesChange::set(checked)).await
    }

    async fn change(&self, id: Uuid, resources: ResourcesChange) -> Result<(), TestError> {
        let change = ClientGrantChange {
            label: None,
            permissions: NOTES
                .iter()
                .map(|permission| permission.as_str().to_owned())
                .collect(),
            expires_at: instant() + SignedDuration::from_hours(24),
            ask_first: AskFirstChange::keep(),
            write_limit_per_day: LimitChange::Keep,
            spend_limit_per_day: LimitChange::Keep,
            resources,
        };
        self.grants().change(self.owner_id, id, change).await?;
        Ok(())
    }

    /// The assistant as the door saw it while the user had chosen `notebooks`.
    async fn assistant(&self, notebooks: &[Uuid]) -> Result<Caller, TestError> {
        let caller = self.grants().caller(self.owner_id, &assistant()).await?;
        self.choose(client_id_of(&caller), notebooks).await?;
        Ok(self.grants().caller(self.owner_id, &assistant()).await?)
    }

    async fn write(&self, caller: &Caller, notebook_id: Uuid) -> Result<Uuid, RecheckError> {
        let id = Uuid::now_v7();
        let mut transaction = self.pool.begin().await?;
        sqlx::query("INSERT INTO notes (id, owner_id, notebook_id) VALUES ($1, $2, $3)")
            .bind(id)
            .bind(self.owner_id)
            .bind(notebook_id)
            .execute(&mut *transaction)
            .await?;
        let containers = [notebook_id];
        let touched = [Touches::new(NOTES_WRITE, &containers)];
        let clock = FixedClock(instant());
        caller
            .recheck_objects(&mut transaction, self.owner_id, &touched, &clock)
            .await?;
        transaction.commit().await?;
        Ok(id)
    }

    async fn move_note(&self, caller: &Caller, id: Uuid, to: Uuid) -> Result<(), RecheckError> {
        let mut transaction = self.pool.begin().await?;
        let from: Uuid = sqlx::query_scalar(
            "SELECT notebook_id FROM notes WHERE owner_id = $1 AND id = $2 FOR UPDATE",
        )
        .bind(self.owner_id)
        .bind(id)
        .fetch_one(&mut *transaction)
        .await?;
        sqlx::query("UPDATE notes SET notebook_id = $3 WHERE owner_id = $1 AND id = $2")
            .bind(self.owner_id)
            .bind(id)
            .bind(to)
            .execute(&mut *transaction)
            .await?;
        let containers = [from, to];
        let touched = [Touches::new(NOTES_WRITE, &containers)];
        let clock = FixedClock(instant());
        caller
            .recheck_objects(&mut transaction, self.owner_id, &touched, &clock)
            .await?;
        Ok(transaction.commit().await?)
    }

    async fn notebooks(&self) -> Result<Vec<Uuid>, TestError> {
        Ok(
            sqlx::query_scalar("SELECT notebook_id FROM notes WHERE owner_id = $1 ORDER BY id")
                .bind(self.owner_id)
                .fetch_all(&self.pool)
                .await?,
        )
    }

    async fn job(&self, via: Via, notebook_id: Uuid) -> Result<(), RecheckError> {
        let mut connection = self.pool.acquire().await?;
        let containers = [notebook_id];
        let touched = [Touches::new(NOTES_WRITE, &containers)];
        let clock = FixedClock(instant());
        recheck_credential_objects(&mut connection, self.owner_id, via, &touched, &clock).await
    }
}

fn is_outside<T>(answer: &Result<T, RecheckError>) -> bool {
    matches!(answer, Err(RecheckError::OutsideSelection))
}

fn is_unsupported<T>(answer: &Result<T, RecheckError>) -> bool {
    matches!(answer, Err(RecheckError::SelectionUnsupported(_)))
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_narrowing_between_check_and_write_gives_no_write() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let account = Account::new(&pool).await?;
    let (work, diary) = (account.work, account.diary);
    let caller = account.assistant(&[work, diary]).await?;
    let id = client_id_of(&caller);
    let kept = account.write(&caller, work).await?;
    account.write(&caller, diary).await?;
    account.move_note(&caller, kept, diary).await?;
    account.move_note(&caller, kept, work).await?;

    account.choose(id, &[work]).await?;
    let refused = account.write(&caller, diary).await;
    assert!(is_outside(&refused));
    assert!(is_outside(&account.move_note(&caller, kept, diary).await));
    account.write(&caller, work).await?;
    assert_eq!(account.notebooks().await?, [work, diary, work]);
    let answer = refused.err().ok_or("a refusal")?;
    assert_eq!(answer.refusal_code(), Some("not_found"));
    assert_eq!(answer.into_response().status(), StatusCode::NOT_FOUND);

    account.choose(id, &[diary]).await?;
    assert!(is_outside(&account.move_note(&caller, kept, diary).await));
    account.change(id, ResourcesChange::every()).await?;
    account.move_note(&caller, kept, diary).await?;
    assert_eq!(account.notebooks().await?, [diary, diary, work]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_narrowing_waits_for_a_write_that_already_checked() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let account = Account::new(&pool).await?;
    let (work, diary) = (account.work, account.diary);
    let caller = account.assistant(&[work, diary]).await?;
    let id = client_id_of(&caller);

    let mut transaction = pool.begin().await?;
    let containers = [diary];
    let touched = [Touches::new(NOTES_WRITE, &containers)];
    let clock = FixedClock(instant());
    caller
        .recheck_objects(&mut transaction, account.owner_id, &touched, &clock)
        .await?;
    let narrowing = {
        let account = account.clone();
        tokio::spawn(async move { account.choose(id, &[work]).await })
    };
    wait_for_blocked_update(&pool).await?;
    assert!(!narrowing.is_finished());
    transaction.commit().await?;
    tokio::time::timeout(PATIENCE, narrowing).await???;
    assert!(is_outside(&account.write(&caller, diary).await));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_write_that_names_no_object_is_closed_to_a_limited_credential() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let account = Account::new(&pool).await?;
    let (owner_id, clock) = (account.owner_id, FixedClock(instant()));
    let caller = account.assistant(&[account.work]).await?;
    let via = caller.via().ok_or("a grant")?;
    let mut connection = pool.acquire().await?;

    let needed = &[NOTES_WRITE];
    let plain = caller
        .recheck(&mut connection, owner_id, needed, &clock)
        .await;
    assert!(is_unsupported(&plain));
    let of_job = recheck_credential(&mut connection, owner_id, via, needed, &clock).await;
    assert!(is_unsupported(&of_job));
    let spend = Spend {
        operation_id: Uuid::now_v7(),
        units: 1,
    };
    let spent = caller
        .reserve_spend(&mut connection, owner_id, needed, spend, &clock)
        .await;
    assert!(is_unsupported(&spent));
    let without_notebook = [Touches::new(NOTES_WRITE, &[])];
    let loose = caller
        .recheck_objects(&mut connection, owner_id, &without_notebook, &clock)
        .await;
    assert!(is_unsupported(&loose));

    account
        .change(client_id_of(&caller), ResourcesChange::every())
        .await?;
    caller
        .recheck(&mut connection, owner_id, needed, &clock)
        .await?;
    Ok(())
}

async fn store_choice(pool: &PgPool, via: Via, resources: &str) -> Result<(), TestError> {
    let (table, id) = match via {
        Via::OauthClient(id) => ("client_grants", id),
        Via::ApiToken(id) => ("api_tokens", id),
        Via::Session | Via::System => return Err("only a credential has a choice".into()),
    };
    let statement = format!("UPDATE {table} SET resources = $2 WHERE id = $1");
    let resources: serde_json::Value = serde_json::from_str(resources)?;
    sqlx::query(sqlx::AssertSqlSafe(statement))
        .bind(id)
        .bind(Json(resources))
        .execute(pool)
        .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_job_reads_the_choice_of_both_credential_kinds_again() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let account = Account::new(&pool).await?;
    let (work, diary) = (account.work, account.diary);
    let client = account.assistant(&[work, diary]).await?;
    let (token, _, _) = token_caller(&pool, account.owner_id).await?;
    let stranger = Account::new(&pool).await?;

    for caller in [client, token] {
        let via = caller.via().ok_or("a credential")?;
        let chosen = ChosenObjects::new(BTreeMap::from([(NOTEBOOK.to_owned(), vec![work])]))?;
        store_choice(&pool, via, &serde_json::to_string(&chosen)?).await?;
        account.job(via, work).await?;
        assert!(is_outside(&account.job(via, diary).await), "{via:?}");
        assert!(stranger.job(via, work).await.is_err(), "{via:?}");

        store_choice(&pool, via, r#"{"notebook": []}"#).await?;
        assert!(
            matches!(
                account.job(via, work).await,
                Err(RecheckError::GrantRequired(_) | RecheckError::InactiveToken)
            ),
            "an unreadable choice ends {via:?}"
        );
        store_choice(&pool, via, "{}").await?;
        account.job(via, diary).await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_started_job_of_a_limited_credential_names_its_objects() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let account = Account::new(&pool).await?;
    let (work, diary) = ([account.work], [account.diary]);
    let client = account.assistant(&work).await?;
    let (token, _, _) = token_caller(&pool, account.owner_id).await?;
    let token_via = token.via().ok_or("a token")?;
    let choice = serde_json::json!({ NOTEBOOK: work }).to_string();
    store_choice(&pool, token_via, &choice).await?;
    let stored: NeededPermissions = serde_json::from_value(serde_json::json!(["notes:write"]))?;
    let clock = FixedClock(instant());
    let mut connection = pool.acquire().await?;

    for via in [client.via().ok_or("a grant")?, token_via] {
        for needed in [Some(&stored), None] {
            let mut answers = Vec::new();
            for touched in [
                &[][..],
                &[Touches::new(NOTES_READ, &work)],
                &[Touches::new(NOTES_WRITE, &diary)],
                &[Touches::new(NOTES_WRITE, &work)],
            ] {
                let checked = recheck_started_job(
                    &mut connection,
                    account.owner_id,
                    via,
                    needed,
                    &[NOTES_WRITE],
                    touched,
                    &clock,
                );
                answers.push(checked.await.map_err(|error| error.refusal_code()));
            }
            let unsupported = Err(Some("selection_unsupported"));
            let expected = [unsupported, unsupported, Err(Some("not_found")), Ok(())];
            assert_eq!(answers, expected, "{via:?} {needed:?}");
        }
    }
    Ok(())
}
