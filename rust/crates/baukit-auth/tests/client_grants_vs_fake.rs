#![cfg(test)]
//! Holds `InMemoryClientGrantStore` equal to `PostgresClientGrantStore` on generated command streams.

use std::{collections::BTreeSet, error::Error, num::NonZeroU32};

use baukit_auth::ask_first::AskFirstChange;
use baukit_auth::chosen_objects::{
    CheckedObjects, ResourcesChange, SelectableObject, SelectableObjects, SelectableObjectsError,
    SelectablePage, SelectableQuery,
};
use baukit_auth::client_grant::{
    ClientGrant, ClientGrantChange, ClientGrantChangeError, ClientGrantStore,
    ClientGrantStoreError, LimitChange, NewClientGrant, PostgresClientGrantStore, ReplacementGrant,
};
use baukit_test::{
    DifferentialConfig, DifferentialRng, DifferentialSubject, InMemoryClientGrantStore,
    assert_differential,
};
use jiff::{SignedDuration, Timestamp};
use sqlx::PgPool;
use uuid::Uuid;

use crate::merged::migrations;

const OWNERS: u64 = 2;
const GRANT_SLOTS: u64 = 4;
const NEW_GRANT_SLOTS: u64 = 8;
const CLIENTS: u64 = 2;
const ISSUERS: u64 = 2;
const MAX_OFFSET_S: u64 = 6;
const MAX_LIFETIME_S: u64 = 3;
const STREAMS: u64 = 256;

#[derive(Clone, Copy, Debug)]
struct Target {
    owner: u64,
    grant: u64,
    at_s: u64,
}

#[derive(Clone, Copy, Debug)]
enum AskFirst {
    Keep,
    KeepAndAskForNew,
    Set(&'static [&'static str]),
}

impl AskFirst {
    fn change(self) -> AskFirstChange {
        match self {
            Self::Keep => AskFirstChange::keep(),
            Self::KeepAndAskForNew => {
                AskFirstChange::keep().with_added(permissions(&["notes:write", "notes:delete"]))
            }
            Self::Set(chosen) => AskFirstChange::set(chosen.iter().copied()),
        }
    }
}

const OWN: Uuid = Uuid::from_u128(1);
const OTHER: Uuid = Uuid::from_u128(2);
const DELETED: Uuid = Uuid::from_u128(3);

#[derive(Clone, Copy, Debug)]
enum Resources {
    Keep,
    Every,
    Choose(&'static [Uuid]),
}

impl Resources {
    async fn change(self, uses_notebooks: bool) -> ResourcesChange {
        let types = uses_notebooks.then(|| "notebook".to_owned());
        let change = match self {
            Self::Keep => ResourcesChange::keep(),
            Self::Every => ResourcesChange::every(),
            Self::Choose(ids) => {
                let wanted = [("notebook".to_owned(), ids.to_vec())].into();
                let checked = CheckedObjects::check(&Notebooks, Uuid::nil(), wanted).await;
                ResourcesChange::set(checked.expect("checked objects"))
            }
        };
        change.with_types(types.into_iter().collect())
    }
}

struct Notebooks;

impl SelectableObjects for Notebooks {
    async fn named(
        &self,
        _: Uuid,
        _: &str,
        ids: &[Uuid],
    ) -> Result<Vec<SelectableObject>, SelectableObjectsError> {
        let known = ids.iter().filter(|id| **id != DELETED);
        let named = known.map(|id| SelectableObject {
            id: *id,
            name: String::new(),
        });
        Ok(named.collect())
    }

    async fn page(
        &self,
        _: Uuid,
        _: &str,
        _: SelectableQuery<'_>,
    ) -> Result<SelectablePage, SelectableObjectsError> {
        Ok(SelectablePage::default())
    }
}

#[derive(Clone, Debug)]
enum Command {
    Contact {
        target: Target,
        issuer: u64,
        client: u64,
        lifetime_s: u64,
    },
    Touch(Target),
    Change {
        target: Target,
        labelled: bool,
        permissions: &'static [&'static str],
        ask_first: AskFirst,
        write_limit: LimitChange,
        spend_limit: LimitChange,
        resources: Resources,
        uses_notebooks: bool,
        lifetime_s: u64,
    },
    Revoke(Target),
    Reconnect {
        target: Target,
        new: u64,
        lifetime_s: u64,
    },
    List {
        owner: u64,
        at_s: u64,
    },
}

fn generate(rng: &mut DifferentialRng) -> Command {
    let target = Target {
        owner: rng.below(OWNERS),
        grant: rng.below(GRANT_SLOTS),
        at_s: rng.below(MAX_OFFSET_S),
    };
    let lifetime_s = 1 + rng.below(MAX_LIFETIME_S);
    match rng.below(12) {
        0 | 1 => Command::Contact {
            target,
            issuer: rng.below(ISSUERS),
            client: rng.below(CLIENTS),
            lifetime_s,
        },
        2 => Command::Touch(target),
        3 | 7 | 9 => Command::Change {
            target,
            labelled: rng.below(4) > 0,
            permissions: match rng.below(3) {
                0 => &[],
                1 => &["notes:write"],
                _ => &["notes:write", "notes:delete"],
            },
            ask_first: match rng.below(4) {
                0 => AskFirst::Keep,
                1 | 2 => AskFirst::KeepAndAskForNew,
                _ => AskFirst::Set(&[]),
            },
            write_limit: limit_change(rng),
            spend_limit: limit_change(rng),
            resources: match rng.below(6) {
                0 | 1 => Resources::Keep,
                2 => Resources::Every,
                3 => Resources::Choose(&[OWN]),
                4 => Resources::Choose(&[OWN, OTHER]),
                _ => Resources::Choose(&[OTHER, DELETED]),
            },
            uses_notebooks: rng.below(4) > 0,
            lifetime_s,
        },
        4 | 8 => Command::Revoke(target),
        5 | 6 | 10 => Command::Reconnect {
            target,
            new: rng.below(NEW_GRANT_SLOTS),
            lifetime_s,
        },
        _ => Command::List {
            owner: target.owner,
            at_s: target.at_s,
        },
    }
}

fn limit_change(rng: &mut DifferentialRng) -> LimitChange {
    match rng.below(4) {
        0 => LimitChange::Keep,
        1 => LimitChange::Remove,
        _ => NonZeroU32::new(20).map_or(LimitChange::Remove, LimitChange::Set),
    }
}

fn id(slot: u64) -> Uuid {
    Uuid::from_u128(u128::from(slot) + 1)
}

fn owner_id(slot: u64) -> Uuid {
    Uuid::from_u128((u128::from(slot) + 1) << 64)
}

fn instant(offset_s: u64) -> Timestamp {
    let base = jiff::tz::TimeZone::UTC
        .to_timestamp(jiff::civil::datetime(2026, 9, 27, 12, 0, 0, 0))
        .expect("valid test instant");
    base + SignedDuration::from_secs(i64::try_from(offset_s).unwrap_or(0))
}

fn permissions(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

fn replacement(slot: u64, at_s: u64, lifetime_s: u64) -> ReplacementGrant {
    ReplacementGrant {
        id: id(slot),
        permissions: permissions(&["notes:read"]),
        created_at: instant(at_s),
        expires_at: instant(at_s + lifetime_s),
    }
}

/// What a caller observes. A failure compares by kind, since its diagnostic is private to each
/// adapter.
#[derive(Debug, PartialEq, Eq)]
enum Observed {
    Contacted(ClientGrant),
    Done,
    Changed(Option<ClientGrant>),
    Refused,
    Revoked(bool),
    Reconnected(Option<ClientGrant>),
    Listed(Vec<ClientGrant>),
    Failed,
}

struct Driver<S>(S);

impl<S: ClientGrantStore> DifferentialSubject<Command> for Driver<S> {
    type Output = Observed;

    async fn apply(&mut self, command: &Command) -> Observed {
        let store = &self.0;
        let result = match *command {
            Command::Contact {
                target,
                issuer,
                client,
                lifetime_s,
            } => store
                .find_or_create(NewClientGrant {
                    id: id(target.grant),
                    owner_id: owner_id(target.owner),
                    issuer: format!("https://{issuer}.example"),
                    client_id: format!("client {client}"),
                    permissions: permissions(&["notes:read"]),
                    created_at: instant(target.at_s),
                    expires_at: instant(target.at_s + lifetime_s),
                })
                .await
                .map(Observed::Contacted),
            Command::Touch(target) => store
                .touch_last_used(
                    owner_id(target.owner),
                    id(target.grant),
                    instant(target.at_s),
                )
                .await
                .map(|()| Observed::Done),
            Command::Change { .. } => changed(store, command).await,
            Command::Revoke(target) => store
                .revoke(
                    owner_id(target.owner),
                    id(target.grant),
                    instant(target.at_s),
                )
                .await
                .map(Observed::Revoked),
            Command::Reconnect {
                target,
                new,
                lifetime_s,
            } => store
                .reconnect(
                    owner_id(target.owner),
                    id(target.grant),
                    replacement(new, target.at_s, lifetime_s),
                )
                .await
                .map(Observed::Reconnected),
            Command::List { owner, at_s } => store
                .list_for_owner(owner_id(owner), instant(at_s))
                .await
                .map(Observed::Listed),
        };
        result.unwrap_or(Observed::Failed)
    }
}

/// Applies a [`Command::Change`].
async fn changed<S: ClientGrantStore>(
    store: &S,
    command: &Command,
) -> Result<Observed, ClientGrantStoreError> {
    let Command::Change {
        target,
        labelled,
        permissions: allowed,
        ask_first,
        write_limit,
        spend_limit,
        resources,
        uses_notebooks,
        lifetime_s,
    } = *command
    else {
        return Ok(Observed::Done);
    };
    store
        .change(
            owner_id(target.owner),
            id(target.grant),
            ClientGrantChange {
                label: labelled.then(|| "Work laptop".to_owned()),
                permissions: permissions(allowed),
                ask_first: ask_first.change(),
                write_limit_per_day: write_limit,
                spend_limit_per_day: spend_limit,
                resources: resources.change(uses_notebooks).await,
                expires_at: instant(MAX_OFFSET_S + target.at_s + lifetime_s),
            },
            instant(target.at_s),
        )
        .await
        .map(Observed::Changed)
        .or_else(|error| match error {
            ClientGrantChangeError::InvalidResources(_) => Ok(Observed::Refused),
            ClientGrantChangeError::Storage(error) => Err(error),
        })
}

async fn emptied(pool: &PgPool) -> Result<Driver<PostgresClientGrantStore>, String> {
    sqlx::query("TRUNCATE client_grants")
        .execute(pool)
        .await
        .map_err(|error| error.to_string())?;
    Ok(Driver(PostgresClientGrantStore::new(pool.clone())))
}

async fn memory() -> Result<Driver<InMemoryClientGrantStore>, String> {
    Ok(Driver(InMemoryClientGrantStore::new()))
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn memory_store_matches_postgres_on_generated_streams()
-> Result<(), Box<dyn Error + Send + Sync>> {
    let migrations = migrations()?;
    let fixture = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = PgPool::connect(fixture.connection_url()).await?;
    assert_differential(
        DifferentialConfig {
            seeds: STREAMS,
            ..DifferentialConfig::default()
        },
        || generate,
        async || emptied(&pool).await,
        memory,
    )
    .await;
    Ok(())
}

#[tokio::test]
async fn generated_streams_reach_every_outcome() {
    let mut rng = DifferentialRng::new(1);
    let mut outcomes = BTreeSet::new();
    for _ in 0..STREAMS {
        let mut driver = memory().await.expect("driver");
        for _ in 0..DifferentialConfig::default().steps {
            let observed = driver.apply(&generate(&mut rng)).await;
            if let Observed::Reconnected(Some(grant)) = &observed
                && grant.write_limit_per_day.is_some()
                && grant.spend_limit_per_day.is_none()
            {
                outcomes.insert("kept the limit");
            }
            outcomes.insert(match observed {
                Observed::Contacted(grant) if grant.revoked_at.is_some() => "contacted revoked",
                Observed::Contacted(grant) if grant.last_used_at.is_some() => "contacted used",
                Observed::Changed(Some(grant)) if grant.ask_first.len() == 1 => {
                    "asks for one of two"
                }
                Observed::Changed(Some(grant)) if !grant.resources.is_empty() => "narrowed",
                Observed::Changed(Some(_)) => "changed",
                Observed::Refused => "refused the objects",
                Observed::Revoked(true) => "revoked",
                Observed::Reconnected(Some(grant)) if grant.label.is_some() => "kept the label",
                Observed::Listed(grants) if grants.len() > 1 => "listed several",
                Observed::Failed => "failed",
                _ => "other",
            });
        }
    }
    for kind in [
        "contacted revoked",
        "contacted used",
        "changed",
        "narrowed",
        "refused the objects",
        "asks for one of two",
        "revoked",
        "kept the label",
        "kept the limit",
        "listed several",
        "failed",
    ] {
        assert!(outcomes.contains(kind), "no stream reached {kind}");
    }
}
