//! Holds `MemoryAuditLog` equal to `PostgresAuditLog` on generated command streams.
//!
//! The entry table refuses `TRUNCATE`, so every replay writes under fresh tenant ids.
use std::{collections::HashMap, error::Error, num::NonZeroU32, path::PathBuf};

use baukit_audit::{
    Actor, AuditChain, AuditError, AuditEvent, AuditLog, BillingChange, BillingReference, Code,
    ConsentChange, DataClass, LoginMethod, MemoryAuditLog, Outcome, PostgresAuditLog,
    RetentionCursor, RetentionPolicy, RetentionWork, SubjectRef, TenantId,
};
use baukit_test::{DifferentialConfig, DifferentialRng, DifferentialSubject, assert_differential};
use jiff::{SignedDuration, Timestamp};
use sqlx::PgPool;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;

const TENANTS: [&str; 3] = ["a", "b", "c"];
const EXTERNAL_IDS: [&str; 3] = ["user-0", "user-1", "user-2"];
const START_SECOND: i64 = 1_800_000_000;
const SETTABLE: [DataClass; 4] = [
    DataClass::Security,
    DataClass::Privacy,
    DataClass::Consent,
    DataClass::Administration,
];
const BILLING_YEARS_IN_DAYS: i64 = 11 * 366;
const EVENTS: usize = 9;
/// The events that decide when a consent entry goes.
const CONSENT_EVENTS: [usize; 4] = [3, 5, 6, 7];
const DAY: i64 = 24 * 60 * 60;

#[derive(Clone, Copy, Debug)]
enum Command {
    Advance {
        days: i64,
    },
    Append {
        tenant: usize,
        event: usize,
        subject: u8,
    },
    Entries {
        tenant: usize,
        chain: AuditChain,
        after: u64,
        limit: u32,
    },
    Head(usize, AuditChain),
    Tenants {
        after: Option<usize>,
        limit: u32,
    },
    Pseudonym {
        tenant: usize,
        external: usize,
    },
    Forget {
        tenant: usize,
        external: usize,
    },
    Retain {
        tenant: usize,
        days: [i64; SETTABLE.len()],
        batch: Option<(RetentionCursor, NonZeroU32)>,
    },
}

fn chain(rng: &mut DifferentialRng) -> AuditChain {
    let index = rng.index(AuditChain::ALL.len());
    AuditChain::ALL
        .into_iter()
        .nth(index)
        .unwrap_or(AuditChain::Main)
}

fn batch(rng: &mut DifferentialRng) -> Option<(RetentionCursor, NonZeroU32)> {
    if rng.chance(1, 2) {
        return None;
    }
    let limit = NonZeroU32::new(u32::try_from(rng.below(3)).unwrap_or(0) + 1)?;
    let work = if rng.chance(1, 2) {
        RetentionWork::Delete
    } else {
        RetentionWork::Redact {
            after_seq: rng.below(3),
        }
    };
    let chain = chain(rng);
    Some((RetentionCursor { chain, work }, limit))
}

fn event_kind(rng: &mut DifferentialRng) -> usize {
    if rng.chance(1, 2) {
        return rng.index(EVENTS);
    }
    let index = rng.index(CONSENT_EVENTS.len());
    CONSENT_EVENTS.into_iter().nth(index).unwrap_or(0)
}

/// Most commands go to one tenant, so that its chains get long enough for retention.
fn tenant(rng: &mut DifferentialRng) -> usize {
    if rng.chance(3, 4) {
        0
    } else {
        rng.index(TENANTS.len())
    }
}

fn generate(rng: &mut DifferentialRng) -> Command {
    let tenant = tenant(rng);
    let limit = |rng: &mut DifferentialRng| u32::try_from(rng.below(4)).unwrap_or(0);
    match rng.below(13) {
        0..=1 => Command::Advance {
            days: if rng.chance(1, 8) {
                BILLING_YEARS_IN_DAYS
            } else {
                i64::try_from(rng.below(4)).unwrap_or(0)
            },
        },
        2..=5 => Command::Append {
            tenant,
            event: event_kind(rng),
            subject: u8::try_from(rng.below(2)).unwrap_or(0),
        },
        6 => Command::Entries {
            tenant,
            chain: chain(rng),
            after: rng.below(5),
            limit: limit(rng),
        },
        7 => Command::Head(tenant, chain(rng)),
        8 => Command::Tenants {
            after: rng.chance(1, 2).then(|| rng.index(TENANTS.len())),
            limit: limit(rng),
        },
        9 => Command::Pseudonym {
            tenant,
            external: rng.index(EXTERNAL_IDS.len()),
        },
        10 => Command::Forget {
            tenant,
            external: rng.index(EXTERNAL_IDS.len()),
        },
        _ => Command::Retain {
            tenant,
            days: SETTABLE.map(|_| i64::try_from(rng.below(4)).unwrap_or(0) + 1),
            batch: batch(rng),
        },
    }
}

fn event(kind: usize, subject: u8) -> Result<AuditEvent, AuditError> {
    let subject = SubjectRef::from_uuid(Uuid::from_u128(u128::from(subject) + 1));
    Ok(match kind {
        0 => AuditEvent::Login {
            subject,
            method: LoginMethod::Oidc,
            outcome: Outcome::Succeeded,
        },
        1 => AuditEvent::DataExported {
            actor: Actor::Subject(subject),
            subject,
            request_id: Uuid::from_u128(7),
        },
        2 => AuditEvent::AdminAction {
            actor: Actor::System,
            action: Code::new("rotate.keys")?,
            target: None,
        },
        3 => AuditEvent::SubjectErased {
            actor: Actor::System,
            subject,
            request_id: Uuid::from_u128(8),
        },
        4 => AuditEvent::BillingChanged {
            subject,
            change: BillingChange::Purchased,
            reference: BillingReference::new("INV-1")?,
        },
        5 => consent(subject, "analytics", ConsentChange::Granted)?,
        6 => consent(subject, "analytics", ConsentChange::Withdrawn)?,
        7 => consent(subject, "sale", ConsentChange::Granted)?,
        _ => AuditEvent::ConfigChanged {
            actor: Actor::Subject(subject),
            key: Code::new("feature.flag")?,
        },
    })
}

fn consent(
    subject: SubjectRef,
    purpose: &str,
    change: ConsentChange,
) -> Result<AuditEvent, AuditError> {
    Ok(AuditEvent::ConsentChanged {
        subject,
        purpose: Code::new(purpose)?,
        policy_version: Code::new("v1")?,
        change,
        given_at: None,
    })
}

fn external_id(index: usize) -> Result<&'static str, AuditError> {
    EXTERNAL_IDS
        .get(index)
        .copied()
        .ok_or(AuditError::InvalidInput("external id index"))
}

#[derive(Debug, PartialEq)]
enum Observed {
    Nothing,
    Value(String),
    Pseudonym { repeated: bool },
    InvalidInput(&'static str),
    Failed,
}

/// One log plus the per-replay tenant prefix and the pseudonyms it handed out.
struct Driver<L> {
    log: L,
    prefix: String,
    now: Timestamp,
    pseudonyms: HashMap<(usize, usize), SubjectRef>,
}

impl<L> Driver<L> {
    fn new(log: L, run: u32) -> Self {
        Self {
            log,
            prefix: format!("r{run:05}-"),
            now: Timestamp::from_second(START_SECOND).unwrap_or(Timestamp::UNIX_EPOCH),
            pseudonyms: HashMap::new(),
        }
    }

    fn tenant(&self, index: usize) -> Result<TenantId, AuditError> {
        let name = TENANTS
            .get(index)
            .ok_or(AuditError::InvalidInput("tenant index"))?;
        TenantId::new(&format!("{}{name}", self.prefix))
    }
}

fn shown<T: std::fmt::Debug>(result: Result<T, AuditError>) -> Observed {
    match result {
        Ok(value) => Observed::Value(format!("{value:?}")),
        Err(AuditError::InvalidInput(reason)) => Observed::InvalidInput(reason),
        Err(_) => Observed::Failed,
    }
}

impl<L: AuditLog> DifferentialSubject<Command> for Driver<L> {
    type Output = Observed;

    async fn apply(&mut self, command: &Command) -> Observed {
        self.run(command)
            .await
            .unwrap_or_else(|error| shown::<()>(Err(error)))
    }
}

impl<L: AuditLog> Driver<L> {
    async fn run(&mut self, command: &Command) -> Result<Observed, AuditError> {
        Ok(match *command {
            Command::Advance { days } => {
                self.now = self
                    .now
                    .saturating_add(SignedDuration::from_secs(days * DAY))
                    .unwrap_or(self.now);
                Observed::Nothing
            }
            Command::Append {
                tenant,
                event: kind,
                subject,
            } => shown(
                self.log
                    .append(&self.tenant(tenant)?, &event(kind, subject)?, self.now)
                    .await,
            ),
            Command::Entries {
                tenant,
                chain,
                after,
                limit,
            } => shown(
                self.log
                    .entries(&self.tenant(tenant)?, chain, after, limit)
                    .await,
            ),
            Command::Head(tenant, chain) => {
                shown(self.log.head(&self.tenant(tenant)?, chain).await)
            }
            Command::Tenants { after, limit } => {
                let after = match after {
                    Some(index) => self.tenant(index)?,
                    None => TenantId::new(&self.prefix)?,
                };
                shown(self.log.tenants(Some(&after), limit).await)
            }
            Command::Pseudonym { tenant, external } => {
                match self
                    .log
                    .pseudonym(&self.tenant(tenant)?, external_id(external)?)
                    .await
                {
                    Ok(subject) => {
                        let previous = self.pseudonyms.insert((tenant, external), subject);
                        Observed::Pseudonym {
                            repeated: previous == Some(subject),
                        }
                    }
                    Err(error) => shown::<()>(Err(error)),
                }
            }
            Command::Forget { tenant, external } => {
                let forgotten = self
                    .log
                    .forget_subject(&self.tenant(tenant)?, external_id(external)?)
                    .await;
                if matches!(forgotten, Ok(true)) {
                    self.pseudonyms.remove(&(tenant, external));
                }
                shown(forgotten)
            }
            Command::Retain {
                tenant,
                days,
                batch,
            } => self.retain(&self.tenant(tenant)?, days, batch).await?,
        })
    }

    async fn retain(
        &self,
        tenant: &TenantId,
        days: [i64; SETTABLE.len()],
        batch: Option<(RetentionCursor, NonZeroU32)>,
    ) -> Result<Observed, AuditError> {
        let mut policy = RetentionPolicy::default();
        for (class, days) in SETTABLE.into_iter().zip(days) {
            policy = policy.with_days(class, days)?;
        }
        Ok(match batch {
            Some((from, limit)) => shown(
                self.log
                    .retain_batch(tenant, &policy, self.now, from, limit)
                    .await,
            ),
            None => shown(self.log.apply_retention(tenant, &policy, self.now).await),
        })
    }
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn memory_log_matches_postgres_on_generated_streams() -> Result<(), TestError> {
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let container = baukit_test::start_postgres_with_migrations(migrations).await?;
    let pool = PgPool::connect(container.connection_url()).await?;
    let (mut left_runs, mut right_runs) = (0_u32, 0_u32);
    assert_differential(
        DifferentialConfig::default(),
        || generate,
        async || {
            left_runs += 1;
            Ok::<_, String>(Driver::new(PostgresAuditLog::new(pool.clone()), left_runs))
        },
        async || {
            right_runs += 1;
            Ok::<_, String>(Driver::new(MemoryAuditLog::new(), right_runs))
        },
    )
    .await;
    Ok(())
}
