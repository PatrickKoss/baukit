use std::{
    collections::BTreeSet,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Instant,
};

use baukit_credential_vault::managed::{ManagedKeys, MemoryKeyRingStore, RowWriteError};
use jiff::SignedDuration;
use tracing_subscriber::layer::SubscriberExt as _;

use super::super::{
    idp::{IdpError, TokenSet},
    ring_tests::memory_keys,
    store::{AnswerShare, Backend, Claim, ErasedSession, TimedRow},
};
use super::*;

fn sample_row(now: Timestamp) -> SessionRow {
    SessionRow {
        id: Uuid::now_v7(),
        secret_hash: vec![1, 2, 3],
        family_id: Uuid::now_v7(),
        subject: "alice".to_owned(),
        tokens: None,
        created_at: now,
        last_used_at: now,
        idle_expires_at: after(now, Duration::from_secs(600)),
        absolute_expires_at: after(now, Duration::from_secs(3_600)),
        revoked_at: None,
        rotated_to: None,
        grace_expires_at: Some(after(now, Duration::from_secs(300))),
        grace_until: Some(after(now, GRACE_WINDOW)),
    }
}

#[test]
fn unused_head_may_recover_respects_grace_and_expiry_boundaries() {
    let base = Timestamp::from_second(1_800_000_000).expect("timestamp");
    let mut row = sample_row(base);
    row.grace_until = Some(after(base, Duration::from_secs(10)));
    row.idle_expires_at = after(base, Duration::from_secs(40));
    row.absolute_expires_at = after(base, Duration::from_secs(50));
    let head = UnusedHead {
        row,
        replaced_at: base,
    };

    assert!(!head.may_recover(after(base, Duration::from_secs(10))));
    assert!(head.may_recover(after(base, Duration::from_secs(11))));
    assert!(!head.may_recover(after(base, Duration::from_secs(40))));

    let mut shorter_abs = sample_row(base);
    shorter_abs.grace_until = Some(after(base, Duration::from_secs(10)));
    shorter_abs.idle_expires_at = after(base, Duration::from_secs(50));
    shorter_abs.absolute_expires_at = after(base, Duration::from_secs(40));
    let abs_head = UnusedHead {
        row: shorter_abs,
        replaced_at: base,
    };
    assert!(!abs_head.may_recover(after(base, Duration::from_secs(40))));
}

struct StubTx {
    locked: Option<SessionRow>,
}

impl SessionTransaction for StubTx {
    async fn insert(&mut self, _row: &SessionRow) -> Result<(), RowWriteError> {
        Ok(())
    }

    async fn lock(&mut self, _id: Uuid) -> Result<Option<SessionRow>, sqlx::Error> {
        Ok(self.locked.clone())
    }

    async fn lock_timed(&mut self, _id: Uuid) -> Result<Option<TimedRow>, sqlx::Error> {
        Ok(None)
    }

    async fn read_timed(&mut self, _: Uuid) -> Result<Option<TimedRow>, sqlx::Error> {
        Ok(None)
    }

    async fn signed_in_since(
        &mut self,
        _subject: &str,
        _family_id: Uuid,
        _since: Timestamp,
    ) -> Result<bool, sqlx::Error> {
        Ok(false)
    }

    async fn delete(&mut self, _subject: &str, _id: Uuid) -> Result<(), sqlx::Error> {
        Ok(())
    }

    async fn mark_rotated(&mut self, _id: Uuid, _successor: Uuid) -> Result<(), sqlx::Error> {
        Ok(())
    }

    async fn mark_presented(&mut self, _id: Uuid) -> Result<(), sqlx::Error> {
        Ok(())
    }

    async fn revoke_family(
        &mut self,
        _family_id: Uuid,
        _now: Timestamp,
    ) -> Result<(), sqlx::Error> {
        Ok(())
    }

    async fn erased_session(&mut self, _: Uuid) -> Result<Option<ErasedSession>, sqlx::Error> {
        Ok(None)
    }

    async fn delete_family(&mut self, _family_id: Uuid) -> Result<(), sqlx::Error> {
        Ok(())
    }

    async fn family_head(&mut self, _family_id: Uuid) -> Result<Option<SessionRow>, sqlx::Error> {
        Ok(None)
    }

    async fn commit(self) -> Result<(), sqlx::Error> {
        Ok(())
    }
}

struct StubStore {
    keys: ManagedKeys<MemoryKeyRingStore>,
    locked: Option<SessionRow>,
}

impl SessionStore for StubStore {
    type Keys = MemoryKeyRingStore;
    type Transaction = StubTx;

    type Answers = ();

    fn answers(&self, _: AnswerShare) {}

    async fn answer(
        &self,
        (): &mut (),
        _: &[Claim],
        _: &[Claim],
    ) -> Result<Vec<Uuid>, sqlx::Error> {
        Ok(Vec::new())
    }

    async fn begin_bounded(
        &self,
        access: &SessionAccess,
        _: Backend,
        _: Duration,
    ) -> Result<Self::Transaction, sqlx::Error> {
        self.begin(access).await
    }

    fn keys(&self) -> &ManagedKeys<Self::Keys> {
        &self.keys
    }

    fn connections(&self) -> u32 {
        4
    }

    async fn begin(&self, _: &SessionAccess) -> Result<Self::Transaction, sqlx::Error> {
        Ok(StubTx {
            locked: self.locked.clone(),
        })
    }

    async fn try_begin(
        &self,
        access: &SessionAccess,
    ) -> Result<Option<Self::Transaction>, sqlx::Error> {
        self.begin(access).await.map(Some)
    }
}

struct StubIdp;

impl IdentityProvider for StubIdp {
    async fn exchange(
        &self,
        _code: &str,
        _code_verifier: &str,
        _redirect_uri: &str,
    ) -> Result<TokenSet, IdpError> {
        Err(IdpError::InvalidGrant)
    }

    async fn refresh(&self, _refresh_token: &str) -> Result<TokenSet, IdpError> {
        Err(IdpError::InvalidGrant)
    }

    async fn subject(&self, _id_token: &str) -> Result<String, IdpError> {
        Ok("alice".to_owned())
    }

    async fn revoke(&self, _refresh_token: &str) -> Result<(), IdpError> {
        Ok(())
    }

    fn end_session_url(&self, _id_token: Option<&str>) -> Option<String> {
        None
    }
}

struct FixedClock(Timestamp);

impl Clock for FixedClock {
    fn now(&self) -> Timestamp {
        self.0
    }

    fn instant(&self) -> Instant {
        Instant::now()
    }
}

async fn stub_service(
    locked: Option<SessionRow>,
    now: Timestamp,
) -> SessionService<StubStore, StubIdp, FixedClock> {
    let settings = SessionSettings {
        redirect_uris: BTreeSet::from(["http://localhost:5173/callback".to_owned()]),
        idle_timeout: Duration::from_secs(600),
        absolute_timeout: Duration::from_secs(3_600),
        idp_timeout: Duration::from_secs(10),
    };
    let (_, keys) = memory_keys().await.expect("keys");
    let store = StubStore { keys, locked };
    SessionService::new(
        settings,
        store,
        StubIdp,
        FixedClock(now),
        ConnectionLimits::new(None, 4).expect("limit"),
    )
}

struct WarnCounter(Arc<AtomicUsize>);

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for WarnCounter {
    fn on_event(
        &self,
        event: &tracing::Event<'_>,
        _ctx: tracing_subscriber::layer::Context<'_, S>,
    ) {
        if *event.metadata().level() == tracing::Level::WARN {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
}

#[tokio::test]
async fn lifetimes_warns_once_only_when_refresh_lifetime_is_strictly_shorter_than_idle() {
    let now = Timestamp::from_second(1_800_000_000).expect("timestamp");
    let abs = now + SignedDuration::from_hours(1);
    let service = stub_service(None, now).await;
    let idle = service.settings.idle_timeout;
    let warnings = Arc::new(AtomicUsize::new(0));
    let subscriber = tracing_subscriber::registry().with(WarnCounter(Arc::clone(&warnings)));

    baukit_test::with_capture(subscriber, || {
        service.lifetimes(now, abs, Some(idle));
        service.lifetimes(now, abs, Some(idle + Duration::from_secs(60)));
        assert_eq!(warnings.load(Ordering::SeqCst), 0);
        assert!(!service.checked_refresh_lifetime.load(Ordering::Relaxed));

        service.lifetimes(now, abs, Some(idle - Duration::from_secs(1)));
        assert_eq!(warnings.load(Ordering::SeqCst), 1);
        assert!(service.checked_refresh_lifetime.load(Ordering::Relaxed));

        service.lifetimes(now, abs, Some(idle - Duration::from_secs(1)));
        assert_eq!(warnings.load(Ordering::SeqCst), 1);
    });
}
