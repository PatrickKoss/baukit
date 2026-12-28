//! What each side of a link shows after the other side lost it.
//!
//! `alpha` and `beta` run on their own PostgreSQL and call each other over HTTP.
use super::*;
use tokio::task::JoinHandle;

struct Side {
    db: common::TestDatabase,
    context: Arc<SuiteContext>,
    links: SuiteLinkService,
    delivery: SuiteDeliveryService,
    user: SuiteUser,
    server: JoinHandle<std::io::Result<()>>,
}

impl Side {
    async fn start(
        own: &str,
        peer: &str,
        listener: TcpListener,
        peer_port: u16,
    ) -> Result<Self, Box<dyn Error>> {
        let db = common::postgres_database().await?;
        let port = listener.local_addr()?.port();
        let context = make_context(&db.pool, registry(own, peer, port, peer_port));
        let api = module(&db.pool, Arc::clone(&context), Arc::new(Applier::default()));
        let app = common::app_with_suite(&db.pool, api);
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        let user = SuiteUser {
            id: user(&db.pool, own).await?,
            ..SuiteUser::default()
        };
        Ok(Self {
            links: SuiteLinkService::new(Arc::clone(&context)),
            delivery: SuiteDeliveryService::new(Arc::clone(&context)),
            db,
            context,
            user,
            server,
        })
    }

    /// The status of every link the user sees.
    async fn shown(&self) -> Result<Vec<LinkStatus>, Box<dyn Error>> {
        let links = self.links.list(self.user.id).await?;
        Ok(links.iter().map(|link| link.status).collect())
    }

    async fn age_links(&self, now: Timestamp) -> TestResult {
        sqlx::query("UPDATE suite_links SET created_at=$1")
            .bind((now - SignedDuration::from_hours(24 * 8)).to_sqlx())
            .execute(&self.db.pool)
            .await?;
        Ok(())
    }

    async fn send_queued_revokes(&self, now: Timestamp) -> TestResult {
        let jobs = PostgresJobStore::new(self.db.pool.clone());
        let types = [SUITE_LINKS_REVOKE_JOB_TYPE];
        let lease = std::time::Duration::from_secs(30);
        while let Some(job) = jobs.claim("lost-link", &types, now, lease).await? {
            let action = self
                .delivery
                .revoke(serde_json::from_value(job.payload)?, now)
                .await?;
            assert_eq!(action, DeliveryAction::Delivered);
        }
        Ok(())
    }

    async fn erase(&self) -> TestResult {
        let store = &self.context.store;
        let links = store.links_for_owner_erasure(self.user.id).await?;
        self.delivery.revoke_before_erasure(&links).await;
        let mut transaction = self.db.pool.begin().await?;
        store.erase_owner(&mut transaction, self.user.id).await?;
        transaction.commit().await?;
        Ok(())
    }
}

impl Drop for Side {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn linked_sides() -> Result<(Side, Side), Box<dyn Error>> {
    let alpha_listener = TcpListener::bind("127.0.0.1:0").await?;
    let beta_listener = TcpListener::bind("127.0.0.1:0").await?;
    let alpha_port = alpha_listener.local_addr()?.port();
    let beta_port = beta_listener.local_addr()?.port();
    let alpha = Side::start("alpha", "beta", alpha_listener, beta_port).await?;
    let beta = Side::start("beta", "alpha", beta_listener, alpha_port).await?;
    let now = Timestamp::now();
    let request = LinkStartRequest {
        peer_app: "beta".to_owned(),
        return_url: format!("http://127.0.0.1:{alpha_port}/suite/linked"),
        state_nonce: "nonce".to_owned(),
    };
    let started = alpha.links.start(alpha.user.clone(), request, now).await?;
    let authorization = AuthorizationRequest {
        client: "alpha".to_owned(),
        state: query(&started.authorize_url, "state"),
        code_challenge: query(&started.authorize_url, "code_challenge"),
        hint: None,
        automatic: false,
    };
    let authorized = beta
        .links
        .authorize(beta.user.clone(), authorization, now)
        .await?;
    let code = query(&authorized.redirect_url, "code");
    alpha
        .links
        .complete(alpha.user.clone(), started.request_id, code, now)
        .await?;
    assert_eq!(alpha.shown().await?, [LinkStatus::Active]);
    assert_eq!(beta.shown().await?, [LinkStatus::Active]);
    Ok((alpha, beta))
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_cleanup_on_one_side_ends_the_unused_link_on_both() -> TestResult {
    let (alpha, beta) = linked_sides().await?;
    let now = Timestamp::now();
    alpha.age_links(now).await?;
    beta.age_links(now).await?;
    sqlx::query("UPDATE suite_links SET last_withheld_at=$1")
        .bind(now.to_sqlx())
        .execute(&alpha.db.pool)
        .await?;
    assert_eq!(alpha.context.store.cleanup(now).await?.unused_links, 0);

    assert_eq!(beta.context.store.cleanup(now).await?.unused_links, 1);
    beta.send_queued_revokes(now).await?;

    assert_eq!(beta.shown().await?, []);
    assert_eq!(alpha.shown().await?, []);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_disconnect_reaches_the_peer_after_a_cleanup_of_the_unused_link() -> TestResult {
    let (alpha, beta) = linked_sides().await?;
    let now = Timestamp::now();
    alpha.age_links(now).await?;
    let link = alpha.links.list(alpha.user.id).await?[0].id;
    alpha.links.disconnect(alpha.user.id, link, now).await?;

    alpha.context.store.cleanup(now).await?;
    alpha.send_queued_revokes(Timestamp::now()).await?;

    assert_eq!(beta.shown().await?, []);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_cleanup_keeps_a_revoked_link_for_30_days() -> TestResult {
    let (db, context, owner) = authorizer_fixture().await?;
    let links = SuiteLinkService::new(Arc::clone(&context));
    let now = Timestamp::now();
    let mut revoked = Vec::new();
    for days in [0, 29, 31] {
        let (link, _) = exchange_link(&links, owner, None, None).await?;
        sqlx::query("UPDATE suite_links SET status='revoked', revoked_at=$2 WHERE id=$1")
            .bind(link.id)
            .bind((now - SignedDuration::from_hours(24 * days)).to_sqlx())
            .execute(&db.pool)
            .await?;
        revoked.push(link.id);
    }

    assert_eq!(context.store.cleanup(now).await?.revoked_links, 1);

    let mut kept = Vec::new();
    for id in &revoked {
        kept.push(context.store.find_link(*id).await?.is_some());
    }
    assert_eq!(kept, [true, true, false]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_erasure_ends_the_link_on_the_peer() -> TestResult {
    let (alpha, beta) = linked_sides().await?;

    alpha.erase().await?;

    assert_eq!(alpha.shown().await?, []);
    assert_eq!(beta.shown().await?, []);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_peer_that_missed_the_erasure_needs_attention_after_its_next_event() -> TestResult {
    let (alpha, mut beta) = linked_sides().await?;
    beta.server.abort();
    assert!(
        (&mut beta.server)
            .await
            .is_err_and(|end| end.is_cancelled())
    );

    alpha.erase().await?;

    assert_eq!(alpha.shown().await?, []);
    assert_eq!(beta.shown().await?, [LinkStatus::Active]);

    let link = beta.links.list(beta.user.id).await?[0].id;
    let mut event = activity(10, None).envelope("remote", "beta");
    event.event_type = "beta.activity.completed".into();
    let job = SuiteDeliverJobV1::new(link, event, false);
    let action = beta.delivery.deliver(job, Timestamp::now()).await?;

    assert_eq!(action, DeliveryAction::Unauthorized);
    assert_eq!(beta.shown().await?, [LinkStatus::NeedsAttention]);
    beta.links
        .disconnect(beta.user.id, link, Timestamp::now())
        .await?;
    assert_eq!(beta.shown().await?, []);
    Ok(())
}

#[tokio::test]
async fn a_failed_cleanup_leaves_the_log_line_to_its_caller() -> TestResult {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgres://suite:suite@localhost/suite")?;
    pool.close().await;
    let context = make_context(&pool, registry("alpha", "beta", 12340, 12341));
    let service = SuiteDeliveryService::new(context);
    let capture = baukit_test::TraceCapture::install();

    let cleaned = SuiteDeliveryRunner::cleanup(&service, Timestamp::now()).await;

    assert!(cleaned.is_err(), "{cleaned:?}");
    let lines = capture.log_lines();
    assert!(lines.is_empty(), "{lines:#?}");
    Ok(())
}
