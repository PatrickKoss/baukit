use std::collections::{BTreeMap, BTreeSet};

use baukit_core::savepoint::{BEGIN_LENT, take_back_transaction};
use baukit_jobs::NewJob;
use jiff::Timestamp;
use jiff_sqlx::ToSqlx as _;
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

use super::{
    MemberAccess, MemberChange, MemberCopy, MemberCopyError, MemberProjection,
    changes::{RowChange, listing_changes, row_change},
    jobs::{READ_ATTEMPTS, READ_JOB},
};
use crate::platform::{EventContext, OrganizationRole, SubjectAccounts, SubjectOrganization};

/// The subject of a request that asks for every member.
const EVERYBODY: &str = "";
/// How often a listing repeats its transaction when it meets people that it has not locked.
const LISTING_TRIES: u32 = 3;
/// A read that ran longer than this stores nothing. The sweep keeps the numbers of people for a
/// day, so a read can always compare itself with them.
const LONGEST_READ_SECONDS: f64 = 3600.0;

/// How long an organization that was too large to list waits for the next try.
const TOO_LARGE_PAUSE_SECONDS: f64 = 3600.0;

const LISTINGS_PER_SWEEP: i64 = 50;
const JOBS_PER_SWEEP: i64 = 200;

/// The number of a read and the time before its first page.
#[derive(Clone, Copy, Debug)]
pub(super) struct ReadStart {
    pub number: i64,
    pub known_at: Timestamp,
}

/// What an organization waits for.
#[derive(Debug, Default)]
pub(super) struct OpenReads {
    pub everybody: bool,
    /// The last listing found too many members.
    pub too_large: bool,
    /// That was less than an hour ago.
    pub listing_waits: bool,
    pub people: Vec<String>,
    pub members: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Written {
    Stored,
    /// A newer answer is there, so this one changed nothing.
    Outdated,
}

enum ListingWrite {
    Done(Written),
    /// People joined the copy between the lock of the people and the lock of the organization.
    MorePeople,
}

impl OrganizationRole {
    const fn as_stored(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Admin => "admin",
            Self::Billing => "billing",
            Self::Member => "member",
        }
    }

    fn from_stored(text: &str) -> Result<Self, sqlx::Error> {
        [Self::Owner, Self::Admin, Self::Billing, Self::Member]
            .into_iter()
            .find(|role| role.as_stored() == text)
            .ok_or_else(|| sqlx::Error::Decode("unknown account role".into()))
    }
}

async fn draw(connection: &mut PgConnection) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT nextval('platform_member_reads')")
        .fetch_one(connection)
        .await
}

async fn too_old(connection: &mut PgConnection, read: ReadStart) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT clock_timestamp() - $1 > make_interval(secs => $2)")
        .bind(read.known_at.to_sqlx())
        .bind(LONGEST_READ_SECONDS)
        .fetch_one(connection)
        .await
}

async fn add_organization(
    connection: &mut PgConnection,
    organization: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO platform_member_organizations (organization_id) VALUES ($1)
         ON CONFLICT DO NOTHING",
    )
    .bind(organization)
    .execute(connection)
    .await?;
    Ok(())
}

/// Asks for `subject` in `organization`. The time of the oldest open question stays.
async fn ask(
    connection: &mut PgConnection,
    organization: Uuid,
    subject: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO platform_member_requests AS open (organization_id, suite_subject, asked_at)
         VALUES ($1, $2, nextval('platform_member_reads'))
         ON CONFLICT (organization_id, suite_subject) DO UPDATE
         SET asked_at = GREATEST(open.asked_at, excluded.asked_at)",
    )
    .bind(organization)
    .bind(subject)
    .execute(connection)
    .await?;
    Ok(())
}

async fn write_row(
    connection: &mut PgConnection,
    organization: Uuid,
    subject: &str,
    change: RowChange,
) -> Result<(), sqlx::Error> {
    let query = match change {
        RowChange::Store(role) => sqlx::query(
            "INSERT INTO platform_members (organization_id, suite_subject, account_role)
             VALUES ($1, $2, $3)
             ON CONFLICT (organization_id, suite_subject) DO UPDATE
             SET account_role = excluded.account_role",
        )
        .bind(organization)
        .bind(subject)
        .bind(role.as_stored()),
        RowChange::Delete => sqlx::query(
            "DELETE FROM platform_members WHERE organization_id = $1 AND suite_subject = $2",
        )
        .bind(organization)
        .bind(subject),
    };
    query.execute(connection).await?;
    Ok(())
}

impl RowChange {
    const fn of(self, organization: Uuid, subject: &str) -> MemberChange<'_> {
        match self {
            Self::Store(role) => MemberChange::Listed {
                organization,
                subject,
                role,
            },
            Self::Delete => MemberChange::Gone {
                organization,
                subject,
            },
        }
    }
}

async fn stored_members(
    connection: &mut PgConnection,
    organization: Uuid,
) -> Result<BTreeMap<String, OrganizationRole>, sqlx::Error> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT suite_subject, account_role FROM platform_members WHERE organization_id = $1",
    )
    .bind(organization)
    .fetch_all(connection)
    .await?;
    rows.into_iter()
        .map(|(subject, role)| Ok((subject, OrganizationRole::from_stored(&role)?)))
        .collect()
}

async fn stored_organizations(
    connection: &mut PgConnection,
    subject: &str,
) -> Result<BTreeMap<Uuid, OrganizationRole>, sqlx::Error> {
    let rows: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT organization_id, account_role FROM platform_members WHERE suite_subject = $1",
    )
    .bind(subject)
    .fetch_all(connection)
    .await?;
    rows.into_iter()
        .map(|(organization, role)| Ok((organization, OrganizationRole::from_stored(&role)?)))
        .collect()
}

impl<D, A, P, S> MemberCopy<D, A, P, S> {
    /// What the copy knows about `subject` in `organization`.
    ///
    /// # Errors
    ///
    /// Whatever the query returns.
    pub async fn access(
        &self,
        connection: &mut PgConnection,
        organization: Uuid,
        subject: &str,
    ) -> Result<MemberAccess, sqlx::Error> {
        let (role, read_pending): (Option<String>, bool) = sqlx::query_as(
            "SELECT (SELECT account_role FROM platform_members
                     WHERE organization_id = $1 AND suite_subject = $2),
                    EXISTS (SELECT 1 FROM platform_member_requests
                            WHERE organization_id = $1 AND suite_subject = $2)",
        )
        .bind(organization)
        .bind(subject)
        .fetch_one(connection)
        .await?;
        Ok(MemberAccess {
            role: role
                .as_deref()
                .map(OrganizationRole::from_stored)
                .transpose()?,
            read_pending,
        })
    }

    /// The organizations in which `subject` can use the product, in the order of their ids.
    ///
    /// # Errors
    ///
    /// Whatever the query returns.
    pub async fn organizations_of(
        &self,
        connection: &mut PgConnection,
        subject: &str,
    ) -> Result<Vec<SubjectOrganization>, sqlx::Error> {
        let stored = stored_organizations(connection, subject).await?;
        Ok(stored
            .into_iter()
            .map(|(organization_id, account_role)| SubjectOrganization {
                organization_id,
                account_role,
            })
            .collect())
    }

    /// Deletes everything that the copy holds about `subject`. Call it in
    /// [`ProductErasure::erase`](baukit_erasure::ProductErasure::erase), whose transaction fences
    /// the subject. The fence keeps later answers of the hub out.
    ///
    /// # Errors
    ///
    /// Whatever the queries return.
    pub async fn erase(
        &self,
        connection: &mut PgConnection,
        subject: &str,
    ) -> Result<(), sqlx::Error> {
        for delete in [
            "DELETE FROM platform_members WHERE suite_subject = $1",
            "DELETE FROM platform_member_people WHERE suite_subject = $1",
            "DELETE FROM platform_member_requests WHERE suite_subject = $1",
        ] {
            sqlx::query(delete)
                .bind(subject)
                .execute(&mut *connection)
                .await?;
        }
        Ok(())
    }

    /// Asks for a complete listing of `organization` in the caller's transaction. The worker reads
    /// it after the commit.
    ///
    /// Use it once per organization when a product with members of its own moves to the copy.
    /// Afterwards events and the sweep do it.
    ///
    /// # Errors
    ///
    /// [`MemberCopyError::Unavailable`] when a query fails.
    pub async fn request_organization(
        &self,
        connection: &mut PgConnection,
        organization: Uuid,
    ) -> Result<(), MemberCopyError> {
        add_organization(connection, organization).await?;
        ask(connection, organization, EVERYBODY).await?;
        self.queue_read(connection, organization).await
    }

    pub(super) async fn queue_read(
        &self,
        connection: &mut PgConnection,
        organization: Uuid,
    ) -> Result<(), MemberCopyError> {
        let payload = serde_json::json!({ "organizationId": organization });
        self.jobs
            .enqueue_deduplicated_in_transaction(
                connection,
                NewJob::new(READ_JOB, payload, READ_ATTEMPTS),
                &organization.to_string(),
            )
            .await?;
        Ok(())
    }

    pub(super) async fn start_read(&self) -> Result<ReadStart, MemberCopyError> {
        let (number, known_at): (i64, jiff_sqlx::Timestamp) =
            sqlx::query_as("SELECT nextval('platform_member_reads'), clock_timestamp()")
                .fetch_one(self.jobs.pool())
                .await?;
        Ok(ReadStart {
            number,
            known_at: known_at.to_jiff(),
        })
    }

    pub(super) async fn open_reads(
        &self,
        organization: Uuid,
    ) -> Result<OpenReads, MemberCopyError> {
        let requests: Vec<(String, bool, bool, bool, i64)> = sqlx::query_as(
            "SELECT open.suite_subject, organization.listed_at = 0,
                    organization.too_large_time IS NOT NULL,
                    COALESCE(organization.too_large_time > now() - make_interval(secs => $2), FALSE),
                    (SELECT count(*) FROM platform_members WHERE organization_id = $1)
             FROM platform_member_requests open
             JOIN platform_member_organizations organization USING (organization_id)
             WHERE organization_id = $1
             ORDER BY open.asked_at",
        )
        .bind(organization)
        .bind(TOO_LARGE_PAUSE_SECONDS)
        .fetch_all(self.jobs.pool())
        .await?;
        let mut reads = OpenReads::default();
        for (subject, never_listed, too_large, listing_waits, members) in requests {
            reads.everybody |= never_listed || subject == EVERYBODY;
            reads.too_large = too_large;
            reads.listing_waits = listing_waits;
            reads.members = usize::try_from(members).unwrap_or(usize::MAX);
            if subject != EVERYBODY {
                reads.people.push(subject);
            }
        }
        Ok(reads)
    }

    /// Keeps the next listing away for an hour. The request for everybody stays open and ages.
    pub(super) async fn postpone_listing(&self, organization: Uuid) -> Result<(), sqlx::Error> {
        let mut tx = self.jobs.pool().begin().await?;
        sqlx::query(
            "UPDATE platform_member_organizations SET too_large_time = now()
             WHERE organization_id = $1",
        )
        .bind(organization)
        .execute(&mut *tx)
        .await?;
        ask(&mut tx, organization, EVERYBODY).await?;
        tx.commit().await
    }

    /// Whether a job could answer a request now.
    pub(super) async fn has_open_reads(
        connection: &mut PgConnection,
        organization: Uuid,
    ) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT EXISTS (
                 SELECT 1 FROM platform_member_requests open
                 JOIN platform_member_organizations organization USING (organization_id)
                 WHERE organization_id = $1
                   AND (open.suite_subject <> '' OR organization.too_large_time IS NULL
                        OR organization.too_large_time <= now() - make_interval(secs => $2))
             )",
        )
        .bind(organization)
        .bind(TOO_LARGE_PAUSE_SECONDS)
        .fetch_one(connection)
        .await
    }

    /// Organizations whose last listing is older than the interval, the oldest first.
    pub(super) async fn organizations_to_list(&self) -> Result<Vec<Uuid>, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT organization_id FROM platform_member_organizations
             WHERE (listed_time IS NULL OR listed_time < now() - make_interval(secs => $1))
               AND NOT EXISTS (SELECT 1 FROM platform_member_requests open
                               WHERE open.organization_id
                                     = platform_member_organizations.organization_id
                                 AND open.suite_subject = '')
             ORDER BY listed_time NULLS FIRST, organization_id LIMIT $2",
        )
        .bind(self.settings.listing_interval.as_secs_f64())
        .bind(LISTINGS_PER_SWEEP)
        .fetch_all(self.jobs.pool())
        .await
    }

    /// Organizations with requests that a job could answer now, the oldest request first.
    pub(super) async fn organizations_with_requests(&self) -> Result<Vec<Uuid>, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT organization_id FROM platform_member_requests open
             JOIN platform_member_organizations organization USING (organization_id)
             WHERE open.suite_subject <> '' OR organization.too_large_time IS NULL
                OR organization.too_large_time <= now() - make_interval(secs => $1)
             GROUP BY organization_id ORDER BY min(open.asked_time), organization_id LIMIT $2",
        )
        .bind(TOO_LARGE_PAUSE_SECONDS)
        .bind(JOBS_PER_SWEEP)
        .fetch_all(self.jobs.pool())
        .await
    }

    pub(super) async fn oldest_request_age(&self) -> Result<f64, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT COALESCE(EXTRACT(EPOCH FROM now() - min(asked_time)), 0)::float8
             FROM platform_member_requests",
        )
        .fetch_one(self.jobs.pool())
        .await
    }

    /// Deletes the numbers of people that no read can be older than.
    pub(super) async fn purge_people(&self) -> Result<(), sqlx::Error> {
        sqlx::query(
            "DELETE FROM platform_member_people WHERE read_time < now() - interval '1 day'",
        )
        .execute(self.jobs.pool())
        .await?;
        Ok(())
    }

    async fn begin(&self) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
        self.jobs.pool().begin_with(BEGIN_LENT).await
    }
}

impl<D, A: SubjectAccounts, P, S> MemberCopy<D, A, P, S> {
    /// Locks `subjects` until the transaction ends and returns those whom the copy may store.
    async fn lock_people(
        &self,
        connection: &mut PgConnection,
        known_at: Timestamp,
        subjects: &[&str],
    ) -> Result<BTreeSet<String>, MemberCopyError> {
        let mut context = EventContext::with_postgres(connection);
        let mut writes = self.guard.lock(&mut context, known_at, subjects).await?;
        let mut admitted = BTreeSet::new();
        for subject in subjects {
            let Some(connection) = writes.connection_for(subject)? else {
                continue;
            };
            if !self.settings.only_local_accounts
                || self
                    .guard
                    .accounts()
                    .has_account(connection, subject)
                    .await?
            {
                admitted.insert((*subject).to_owned());
            }
        }
        Ok(admitted)
    }

    /// Stores what an event asks for. `subject` is `None` when it concerns everybody.
    pub(super) async fn note_event(
        &self,
        connection: &mut PgConnection,
        organization: Uuid,
        subject: Option<&str>,
        now: Timestamp,
    ) -> Result<(), MemberCopyError> {
        let admitted = self
            .lock_people(connection, now, subject.as_slice())
            .await?;
        add_organization(connection, organization).await?;
        let never_listed: bool = sqlx::query_scalar(
            "SELECT listed_at = 0 FROM platform_member_organizations WHERE organization_id = $1",
        )
        .bind(organization)
        .fetch_one(&mut *connection)
        .await?;
        if never_listed || subject.is_none() {
            ask(connection, organization, EVERYBODY).await?;
        }
        for person in &admitted {
            ask(connection, organization, person).await?;
        }
        if never_listed || subject.is_none() || !admitted.is_empty() {
            self.queue_read(connection, organization).await?;
        }
        Ok(())
    }
}

impl<D, A: SubjectAccounts, P: MemberProjection, S> MemberCopy<D, A, P, S> {
    async fn project(
        &self,
        transaction: &mut Transaction<'static, Postgres>,
        changes: &[MemberChange<'_>],
    ) -> Result<(), sqlx::Error> {
        for change in changes {
            self.projection.apply(transaction, change).await?;
        }
        take_back_transaction(transaction).await
    }

    /// Stores a complete listing of `organization` and answers the requests that it covers.
    pub(super) async fn store_listing(
        &self,
        organization: Uuid,
        read: ReadStart,
        listed: &BTreeMap<String, OrganizationRole>,
    ) -> Result<Written, MemberCopyError> {
        for _ in 0..LISTING_TRIES {
            if let ListingWrite::Done(written) =
                self.try_store_listing(organization, read, listed).await?
            {
                return Ok(written);
            }
        }
        Err(MemberCopyError::Contested)
    }

    async fn try_store_listing(
        &self,
        organization: Uuid,
        read: ReadStart,
        listed: &BTreeMap<String, OrganizationRole>,
    ) -> Result<ListingWrite, MemberCopyError> {
        let mut tx = self.begin().await?;
        let written_at = draw(&mut tx).await?;
        let known: Vec<String> = sqlx::query_scalar(
            "SELECT suite_subject FROM platform_members WHERE organization_id = $1
             UNION
             SELECT suite_subject FROM platform_member_requests
             WHERE organization_id = $1 AND suite_subject <> ''",
        )
        .bind(organization)
        .fetch_all(&mut *tx)
        .await?;
        let people: BTreeSet<&str> = known
            .iter()
            .chain(listed.keys())
            .map(String::as_str)
            .collect();
        let people: Vec<&str> = people.into_iter().collect();
        let admitted = self.lock_people(&mut tx, read.known_at, &people).await?;

        add_organization(&mut tx, organization).await?;
        let listed_at: i64 = sqlx::query_scalar(
            "SELECT listed_at FROM platform_member_organizations WHERE organization_id = $1
             FOR NO KEY UPDATE",
        )
        .bind(organization)
        .fetch_one(&mut *tx)
        .await?;
        if listed_at >= read.number || too_old(&mut tx, read).await? {
            return Ok(ListingWrite::Done(Written::Outdated));
        }
        let stored = stored_members(&mut tx, organization).await?;
        if stored
            .keys()
            .any(|person| people.binary_search(&person.as_str()).is_err())
        {
            return Ok(ListingWrite::MorePeople);
        }
        let newer: BTreeSet<String> = sqlx::query_scalar(
            "SELECT suite_subject FROM platform_member_people
             WHERE suite_subject = ANY($1) AND read_at > $2",
        )
        .bind(&people)
        .bind(read.number)
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .collect();

        let changes = listing_changes(&stored, listed, &newer, &admitted);
        for (person, change) in &changes {
            write_row(&mut tx, organization, person, *change).await?;
        }
        sqlx::query(
            "UPDATE platform_member_organizations
             SET listed_at = $2, listed_time = now(), too_large_time = NULL
             WHERE organization_id = $1",
        )
        .bind(organization)
        .bind(written_at)
        .execute(&mut *tx)
        .await?;
        answer_listing(&mut tx, organization, read, &people, &newer, &admitted).await?;

        let changes: Vec<_> = changes
            .into_iter()
            .map(|(person, change)| change.of(organization, person))
            .collect();
        self.project(&mut tx, &changes).await?;
        tx.commit().await?;
        Ok(ListingWrite::Done(Written::Stored))
    }

    /// Stores the organizations of `subject` and answers the requests that name them. An organization
    /// with a newer listing keeps its row, and then the answer is [`Written::Outdated`].
    pub(super) async fn store_person(
        &self,
        subject: &str,
        read: ReadStart,
        listed: &BTreeMap<Uuid, OrganizationRole>,
    ) -> Result<Written, MemberCopyError> {
        let mut tx = self.begin().await?;
        let written_at = draw(&mut tx).await?;
        let admitted = self
            .lock_people(&mut tx, read.known_at, &[subject])
            .await?
            .contains(subject);
        let overtaken: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM platform_member_people
                            WHERE suite_subject = $1 AND read_at >= $2)",
        )
        .bind(subject)
        .bind(read.number)
        .fetch_one(&mut *tx)
        .await?;
        if overtaken || too_old(&mut tx, read).await? {
            return Ok(Written::Outdated);
        }

        let stored = stored_organizations(&mut tx, subject).await?;
        let nowhere = BTreeMap::new();
        let listed = if admitted { listed } else { &nowhere };
        let LockedOrganizations { writable, skipped } =
            lock_organizations(&mut tx, subject, read, listed).await?;
        if skipped && writable.is_empty() {
            return Ok(Written::Outdated);
        }
        let mut changes = Vec::new();
        for (organization, never_listed) in &writable {
            let role = listed.get(organization).copied();
            if let Some(change) = row_change(stored.get(organization).copied(), role) {
                write_row(&mut tx, *organization, subject, change).await?;
                changes.push(change.of(*organization, subject));
            }
            if *never_listed && role.is_some() {
                ask(&mut tx, *organization, EVERYBODY).await?;
            }
        }
        if admitted {
            sqlx::query(
                "INSERT INTO platform_member_people (suite_subject, read_at) VALUES ($1, $2)
                 ON CONFLICT (suite_subject) DO UPDATE
                 SET read_at = excluded.read_at, read_time = excluded.read_time",
            )
            .bind(subject)
            .bind(written_at)
            .execute(&mut *tx)
            .await?;
        }
        let answered: Vec<Uuid> = writable.keys().copied().collect();
        sqlx::query(
            "DELETE FROM platform_member_requests
             WHERE suite_subject = $1 AND organization_id = ANY($2) AND asked_at < $3",
        )
        .bind(subject)
        .bind(&answered)
        .bind(read.number)
        .execute(&mut *tx)
        .await?;
        for (organization, never_listed) in &writable {
            if *never_listed && listed.contains_key(organization) {
                self.queue_read(&mut tx, *organization).await?;
            }
        }
        self.project(&mut tx, &changes).await?;
        tx.commit().await?;
        Ok(if skipped {
            Written::Outdated
        } else {
            Written::Stored
        })
    }
}

/// Deletes the requests that a listing answered. Somebody whom the listing skipped gets a request
/// of their own when it answered the one for everybody, because that change may have no other event.
async fn answer_listing(
    connection: &mut PgConnection,
    organization: Uuid,
    read: ReadStart,
    people: &[&str],
    newer: &BTreeSet<String>,
    admitted: &BTreeSet<String>,
) -> Result<(), sqlx::Error> {
    let answered: Vec<&str> = people
        .iter()
        .copied()
        .filter(|person| !newer.contains(*person))
        .chain([EVERYBODY])
        .collect();
    let deleted: Vec<String> = sqlx::query_scalar(
        "WITH answered AS MATERIALIZED (
             SELECT suite_subject FROM platform_member_requests
             WHERE organization_id = $1 AND suite_subject = ANY($2)
             ORDER BY suite_subject FOR UPDATE
         )
         DELETE FROM platform_member_requests open USING answered
         WHERE open.organization_id = $1 AND open.suite_subject = answered.suite_subject
           AND open.asked_at < $3
         RETURNING open.suite_subject",
    )
    .bind(organization)
    .bind(&answered)
    .bind(read.number)
    .fetch_all(&mut *connection)
    .await?;
    if !deleted.iter().any(|subject| subject == EVERYBODY) {
        return Ok(());
    }
    for person in newer.intersection(admitted) {
        ask(connection, organization, person).await?;
    }
    Ok(())
}

/// The organizations that an answer about one person can touch.
struct LockedOrganizations {
    /// Those without a newer listing, with whether nobody has listed them yet.
    writable: BTreeMap<Uuid, bool>,
    /// Whether a newer listing keeps the answer out of one of them.
    skipped: bool,
}

/// Locks every organization that an answer about `subject` can touch.
async fn lock_organizations(
    connection: &mut PgConnection,
    subject: &str,
    read: ReadStart,
    listed: &BTreeMap<Uuid, OrganizationRole>,
) -> Result<LockedOrganizations, sqlx::Error> {
    for organization in listed.keys() {
        add_organization(connection, *organization).await?;
    }
    let listed: Vec<Uuid> = listed.keys().copied().collect();
    let locked: Vec<(Uuid, i64)> = sqlx::query_as(
        "SELECT organization_id, listed_at FROM platform_member_organizations
         WHERE organization_id = ANY($1)
            OR organization_id IN (SELECT organization_id FROM platform_members
                                   WHERE suite_subject = $2)
            OR organization_id IN (SELECT organization_id FROM platform_member_requests
                                   WHERE suite_subject = $2)
         ORDER BY organization_id
         FOR SHARE",
    )
    .bind(&listed)
    .bind(subject)
    .fetch_all(connection)
    .await?;
    let found = locked.len();
    let writable: BTreeMap<Uuid, bool> = locked
        .into_iter()
        .filter(|(_, listed_at)| *listed_at < read.number)
        .map(|(organization, listed_at)| (organization, listed_at == 0))
        .collect();
    Ok(LockedOrganizations {
        skipped: writable.len() < found,
        writable,
    })
}
