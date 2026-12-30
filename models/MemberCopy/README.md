# M-28 MemberCopy

A product keeps a copy of the members of one hub organization. The hub sends an event per change and offers pages to
read. Pages and events overtake each other, events get lost, and people erase their accounts.

The design `request` is the code. The `_current.cfg` configs are rejected designs, or the design with one part left out.

## The protocol

1. An event says that something about a person changed. The product does not store what the event says. It stores a
   request to read that person, in the transaction of the receipt, and answers the event. The first event of an unknown
   organization also stores a request to read everybody. So does an event about the organization itself.
2. A job reads the hub after the commit. A read takes its number before the first page. It serves the requests that
   were stored before that, so one read can answer many events.
3. A write stores its own number for everybody it writes. It counts for a person only if nobody wrote that person
   since the read started. The transaction that writes the rows deletes the requests that the read served.
4. The request of a person whom the write skipped stays. When a listing answered the request for everybody and skipped
   somebody, that person gets a request of their own. Somebody who has no row and is not in the listing needs none,
   because the newer answer and the listing say the same.
5. A removal deletes the row. The number is stored next to it, per person, and once per organization for a listing. So a
   person without a row has a number too.
6. An erasure fences the person and deletes the person's requests. A read never writes a fenced person, whenever it
   started.
7. The product lists everybody again from time to time. The hub gives up on an event after its last attempt, and
   nothing else repairs that.
8. A product can choose to store only people with a local account. Then it has to read a person after it creates the
   account, because no event tells of the organizations that this person already had.

## Other designs

- A read per event, before the product answers it. The hub waits for every read, sends one event of a person at a time,
  and stops all events to the product when an answer says "try later". The events of a large change then hold up
  events that have nothing to do with members. An earlier version of this model checked that design. It is as right as
  `request`, only slower.
- `payload` stores what an event says, in one column for the seat and one for the membership. The numbers protect these
  rows from old pages. Nothing protects them from old events: an event that was sent before a listing and arrives
  after it brings a removed person back. It stays that way when the event of the removal gets lost.
- `revision` stores what an event says and compares a revision of the hub. It needs no read per event, but it needs
  things the hub does not send: a revision that rises with every change of a member or a seat, in every event and on
  every page, and the complete state of the person in every event.

## What maps to what

| Model | Code |
|---|---|
| `Join`, `Leave`, `Seat` | the hub, which writes the change and its events in one transaction |
| `lanes` | the hub sends the events of one person and one type in order, and the next one after an answer |
| `Lose` | the hub gives up after its last attempt |
| `Request`, `RequestEverybody` | `MemberCopyHandler::handle` in the transaction of the inbox receipt |
| `wanted`, `Everybody` | `platform_member_requests`, where an empty subject asks for everybody |
| `StartListing`, `StartForPerson` | `MemberJobs` and `MemberCopy::read_person`, which draw a number from `platform_member_reads` |
| `serves` | the requests whose `asked_at` is lower than the number of the read |
| `Page` | `MemberDirectory::members` or `organizations_for_subject` |
| `fresh` | the number of the read is higher than `platform_member_people.read_at` and `platform_member_organizations.listed_at` |
| `Write` | `store_listing` and `store_person`, one transaction each |
| `Abort` | a crash, a lost lease, a refusal of the hub or an empty call budget |
| `Erase`, `erased` | `ProductErasure::erase` with `MemberCopy::erase`, and the fence that `EventWriteGuard` reads |
| `SignIn` | `MemberCopy::read_person` after the product created the account |
| periodic `StartListing` | the sweep, which stores a request for everybody |

## Invariants

- `RemovedStaysOut`: after the product learned that somebody is out, only newer information gives access again.
- `ErasedStaysOut`: nobody comes back after the product erased the account.
- `StrangersStayOut`: with `OnlyAccounts`, nobody without a local account is stored.
- `Converged`: with no event left to answer and no request open, access is what the hub says. After a lost event
  this needs a read that saw the same change.
- `Settles`: once the hub stops changing, access becomes what the hub says and stays so.

## Configs

State counts are distinct states.

| Config | Expect |
|---|---|
| `MemberCopy.cfg` | pass, 159,000 states, two people, one hub change, and the hub gives up on one event |
| `MemberCopy_three_changes_fixed.cfg` | pass, 167,000 states, one person, three hub changes, a lost event and an erasure |
| `MemberCopy_erasure_fixed.cfg` | pass, 528,000 states, one person erases the account |
| `MemberCopy_switch_fixed.cfg` | pass, 983,000 states, the organization turns the product off or on |
| `MemberCopy_only_accounts_fixed.cfg` | pass, 666,000 states, two people, only people with an account are stored |
| `MemberCopy_only_accounts_one_person_fixed.cfg` | pass, 51,000 states, the same with one person, two hub changes, a lost event and an erasure |
| `MemberCopy_settles_fixed.cfg` | pass of `Settles`, 19,000 states, one person, two hub changes and one lost event |
| `MemberCopy_only_accounts_settle_fixed.cfg` | pass of `Settles`, 28,000 states, one person who creates an account |
| `MemberCopy_revision_fixed.cfg` | pass, 352,000 states, design `revision` |
| `MemberCopy_payload_fixed.cfg` | pass of `Converged` and `ErasedStaysOut`, 5,900 states: design `payload` is right in the end if no event gets lost |
| `MemberCopy_uncompared_read_current.cfg` | violation of `RemovedStaysOut`: old pages overwrite a newer row |
| `MemberCopy_late_start_current.cfg` | violation of `RemovedStaysOut`: the read takes its number after the first page |
| `MemberCopy_mark_in_second_transaction_current.cfg` | violation of `RemovedStaysOut`: an old read writes between the row and its number |
| `MemberCopy_unmarked_removal_current.cfg` | violation of `RemovedStaysOut`: a removal without a number, because the row is gone or never existed |
| `MemberCopy_unmarked_listing_current.cfg` | violation of `RemovedStaysOut`: of two listings the older one writes last |
| `MemberCopy_younger_request_current.cfg` | violation of `Converged`: a read deletes a request that came after its start |
| `MemberCopy_skipped_request_current.cfg` | violation of `Converged`: a read deletes the request of a person whom it did not write |
| `MemberCopy_skipped_person_current.cfg` | violation of `Converged`: a listing answers the request for everybody, skips one person and does not ask again |
| `MemberCopy_no_fence_current.cfg` | violation of `ErasedStaysOut`: the erasure only outdates the running reads, and a later one still finds the person at the hub |
| `MemberCopy_dropped_unknown_current.cfg` | violation of `Converged`: the event of an unknown organization is answered and forgotten |
| `MemberCopy_no_first_listing_current.cfg` | violation of `Converged`: the first event reads one person, and nobody asks for those who joined before |
| `MemberCopy_no_read_after_sign_in_current.cfg` | violation of `Converged`: only people with an account are stored, and nobody reads a person who creates one |
| `MemberCopy_no_periodic_read_current.cfg` | violation of `Settles`: a lost event is never repaired |
| `MemberCopy_payload_late_event_current.cfg` | violation of `RemovedStaysOut`: a listing without the person, then the older event with the seat |
| `MemberCopy_payload_lost_event_current.cfg` | violation of `Converged`: the same, and the event of the removal gets lost |
| `MemberCopy_payload_absent_member_current.cfg` | violation of `Converged`: a listing of seat holders clears the membership of a member without a seat, and the later seat does not bring it back |
| `MemberCopy_payload_removed_seat_current.cfg` | violation of `Converged`: the end of a membership clears the seat that the seat events already set again |
| `MemberCopy_revision_no_tombstone_current.cfg` | violation of `RemovedStaysOut`: the revision of a removed person is gone, so an older read wins |

CI does not run the three configs in `residual/`. All pass. `MemberCopy_two_people_two_changes.cfg` is the main config
with a second hub change and no lost event. It has 4.4 million states and takes a minute. `MemberCopy_two_switches.cfg` has 4.1
million states. `MemberCopy_two_people_settle.cfg` checks `Settles` with two people, one hub change and one lost event.
Run one by hand with `-config residual/MemberCopy_two_people_settle.cfg MemberCopy.tla`.

## Not covered

- `Settles` for two people and more than one hub change. The liveness check did not end within five minutes.
- Roles. A role is part of the answer for a person, so it is as old or as new as the access.
- A second organization. The number of a person spans all of them, because one answer of the hub does. The number of a
  listing belongs to one organization, and a read of a person writes only organizations without a newer listing.
- The return of an erased person. `EventWriteGuard` decides that, and the read after the sign-in brings the rows.
- An organization that the hub hides or closes. Its member pages answer 404, which counts as a listing of nobody.
- A hub that answers from a cache or from a replica that lags. The model needs an answer that is at least as new as the
  event.
- Time. The code deletes the number of a person after a day and lets no read store anything an hour after its start.
- How often the product lists everybody, how many hub calls it may make, and which worker runs the job.

## Trace validation

`tests/member_copy/trace.rs` in `baukit-suite` runs random hub changes, events, jobs and reads after a sign-in
against PostgreSQL. It holds reads at their pages, so other steps overtake them. The `Page` line names the
person on the page and the last person about whom the page tells something. `open` holds the people of the
stored requests, 0 for everybody, and `members` the people with access. Both come from the tables after the
step.

The trace covers one organization, so a sign-in is traced only after its first listing. One case is left out.
Somebody whom the hub names nowhere has no organization to compare, so their read counts although a listing
overtook it. The code then skips the person in the running listing and reads them again. The model drops the
older read instead, and the test ends the running job first.

| Golden | Verdict |
|---|---|
| `removal_overtakes_a_listing.ndjson` | accepted. The listing skips the person who was removed after the first page and leaves a request for them |
| `old_page_brings_a_person_back_rejected_at_10.ndjson` | rejected at the write of the listing, which stores the old page |
| `younger_request_deleted_rejected_at_7.ndjson` | rejected at the write, which deletes a request that arrived after the page |
