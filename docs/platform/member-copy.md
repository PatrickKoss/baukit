# Keep a copy of the members of an organization

At the end of this page your product knows who may use it in which hub organization, without a call to the hub per
request. The module is `baukit_suite::platform::member_copy`, behind the feature `member-copy`. It is for products that
[receive hub events](platform-receiver.md) and check organizations in their own queries, or show a list of colleagues.
A product that only needs the role of the current user is better off with `HubAccountPlan`.

Do not build the copy by hand from the events. Pages of a listing and events overtake each other, an event can arrive
after a newer one or not at all, and a listing can name a person whom your product just erased. The module handles
these cases, and the TLA+ model [`MemberCopy`](../../models/MemberCopy/README.md) checks how it does.

## How it works

1. An event about a seat, a membership or an organization stores a request in the transaction of the receipt. The
   product answers the event at once and does not store what the event says.
2. The commit wakes the worker. A job asks the hub and stores the answer. One read answers all requests that came
   before it, so a change of many people takes a few calls.
3. An answer counts for a person only if nothing newer was stored about them since the read started.
4. A sweep every five minutes asks again for organizations whose last listing is older than a day. That repairs what a
   lost event left behind, because the hub gives up on an event after a number of attempts.

## Set it up

Copy `014_platform_member_copy.sql` (`PLATFORM_MEMBER_COPY_MIGRATION_SQL`) into a forward migration, after the
migrations of baukit-jobs and baukit-erasure. Then build one copy and use it in the API and in the worker:

```rust,ignore
let copy = Arc::new(MemberCopy::new(
    PostgresJobStore::new(pool.clone()),
    EventWriteGuard::new(erasures, ProfileAccounts),
    HubOrganizations::new(hub),
    NoProjection,
    rate_limits,
    MemberCopySettings::default(),
));

// API: in front of the handler that the inbox already has
let handler = MemberCopyHandler::new(Arc::clone(&copy), product_events);

// Worker
let wakeup = JobWakeup::new();
let listener = spawn_enqueue_listener(direct_pool, wakeup.clone(), shutdown.clone());
let sweep = member_sweep()?;
sweep.enqueue_initial(&jobs, now).await?;
let runner = WorkerRunner::new(jobs, MemberJobs::new(copy), config)?
    .with_wakeup(wakeup)
    .with_recurring(sweep)?;
```

- `ProfileAccounts` is the `SubjectAccounts` of the [receiver guide](platform-receiver.md#rows-about-people-in-your-own-handler).
- `rate_limits` holds the budget of hub calls. Every process that uses the copy needs the same store, for example Redis.
  With a store in memory each process has a budget of its own.
- Without the wake-up a request waits until the worker polls. `direct_pool` connects to PostgreSQL without a
  transaction-mode pooler.
- Register `MemberJobs` next to your other job handlers if the worker has some.
- An organization appears in the copy with its first event or with the first `read_person` of one of its members. To
  fill the copy earlier, call `request_organization(connection, id)` for each organization that you know.

## Read it

```rust,ignore
let access = copy.access(&mut connection, organization, suite_subject).await?;
match access.role {
    Some(role) if !access.read_pending => allow(role),
    _ => refuse(),
}
```

`organizations_of(connection, suite_subject)` lists the organizations of a person. You may also join `platform_members`
in your own queries. Never write to the tables of the copy.

If you need the members in a table of your own, implement `MemberProjection` in place of `NoProjection`. It gets each
change in the same transaction. Do not lock its rows before you call the copy, or the two can deadlock.

## How old the copy can be

Normally a change is visible less than a second after its event. It takes longer when the hub does not answer: the job
tries again for about an hour, and the sweep starts a new one every five minutes after that. Until the hub answers, the
copy keeps its last state, so a person who was removed still has access.

`read_pending` is `true` while an event about this person waits for its read. A product with strict rules refuses then,
as in the example above. It says nothing about events of the whole organization, or about an event that the hub never
delivered. Such a change waits for the next listing, at most `listing_interval` plus the time that the reads take. The
alert `BaukitMemberCopyBehind` fires when a request is older than an hour.

## Accounts and erasure

The copy names everybody who can use the product, also people who never opened it. Say so in your privacy text and your
data inventory, or turn on `only_local_accounts`. The copy then stores only people for whom `has_account` is true, and a
request names nobody else either.

With `only_local_accounts` you have to call `read_person(suite_subject)` after every sign-in that creates an account.
No event tells of the organizations that the person was already in, so without the call the person has no access until
the next daily listing. Commit the account first. When the call fails, try it again before you let the person in. Without
the setting the call is still right after an account that was erased comes back.

Call `erase` in `ProductErasure::erase`, in the transaction that baukit-erasure gives you:

```rust,ignore
copy.erase(connection, suite_subject).await?;
```

It deletes the rows, the open requests and the number of the last read. The fence that baukit-erasure writes in the same
transaction keeps the person out, also when a listing that starts later still names them. The suite subject has to be the
erased subject or one that `ProductErasure::further_subjects` returns. Delete rows of your own projection yourself.

For the data inventory:

| Column | Personal | Kept until |
| --- | --- | --- |
| `platform_members.suite_subject`, `account_role` | yes | the person leaves the organization or erases the account |
| `platform_member_requests.suite_subject` | yes | the hub answered, or the person erases the account |
| `platform_member_people.suite_subject` | yes | one day after the last read about the person, or the erasure |
| `platform_member_organizations` | no | the product deletes it |

An organization that the hub no longer knows loses its members with the next listing. Its row stays, and the copy lists
it once per `listing_interval` with one call. Delete the row of `platform_member_organizations` to stop that.

## Limits

| Setting | Default | Meaning |
| --- | --- | --- |
| `calls_per_minute` | 30 | Hub calls of the copy. Tickets and credits use the same allowance of the hub, so stay well below it. |
| `max_members` | 1,000 | The largest organization that the copy lists. |
| `listing_interval` | 24 hours | How often the copy lists an organization again. |
| `only_local_accounts` | off | Store only people with an account. |

A listing takes one PostgreSQL lock per person. The server has `max_locks_per_transaction * max_connections` of them for
all sessions, 6,400 with its defaults, so raise `max_locks_per_transaction` before `max_members`.

A listing has to end within the `job_timeout` of the worker, 10 minutes by default. With pages of 50 people and 30 calls
a minute that is enough for 15,000 members when nothing else needs the budget.

The copy never stores a part of a larger organization. An error in the log names the organization, and
`platform_member_reads_total{outcome="too_many_members"}` counts it. The copy keeps its last list. Events of single
people still take effect, with one read per person. The copy tries the listing again at most once an hour, so it does not
use up the budget of the other organizations. Its request stays open, so `BaukitMemberCopyBehind` fires until a listing
succeeds after you raised the limit.

When the hub answers 429, the client makes no call until the time in `Retry-After` is over, and the jobs wait with it
without using up their attempts. A refusal such as 403 delays only the organization that it is about.

## Test it

Turn on the feature `test-support` in your dev-dependencies. `FakeDirectory` is a hub in memory with the same pages and
errors. `hold_page` stops a read in the middle, so that a test can remove a person or deliver an event before the read
goes on:

```rust,ignore
let hub = FakeDirectory::new(1);
hub.allow(organization, "alice", OrganizationRole::Member).await;
let mut page = hub.hold_page(0).await;
let read = tokio::spawn(async move { copy.read_person("alice").await });
page.reached().await;
hub.remove(organization, "alice").await;
page.release();
```
