# M-28 MemberCopy

A product keeps a copy of the members of one hub organization. The hub sends an event per change and offers pages to
read. Pages and events overtake each other, events get lost, and people erase their accounts.

No code follows this model yet. The `_current.cfg` configs are rejected designs, as in KeyRotation. `Guards:` names the
code that the copy builds on.

## The protocol

The design is called `confirm`.

1. An event says that something about a person changed. The product does not store what the event says. It asks the
   hub for that person, in a read that starts after the event arrived.
2. The first event of an unknown organization reads everybody.
3. A read takes its number before the first page. Every write of a person stores a newer number, in the transaction
   that writes the row and the receipt of the event. A write of a person counts only if nobody wrote that person since
   the read started. The product asks again for the others and answers the event after that.
4. A removal keeps its row, so that it has a number too. A listing of everybody gives its number to the organization,
   which covers the people without a row.
5. An erasure fences the person. A read never writes a fenced person, whenever it started.
6. The product lists everybody again from time to time. The hub gives up on an event after its last attempt, and
   nothing else repairs that.

## Other designs

- `payload` stores what an event says, in one column for the seat and one for the membership. The numbers protect these
  rows from old pages. Nothing protects them from old events: an event that was sent before a listing and arrives
  after it brings a removed person back. It stays that way when the event of the removal gets lost.
- `revision` stores what an event says and compares a revision of the hub. It needs no second read, but it needs
  things the hub does not send: a revision that rises with every change of a member or a seat, in every event and on
  every page, and the complete state of the person in every event.

## What maps to what

| Model | Code |
|---|---|
| `Join`, `Leave`, `Seat` | the hub, which writes the change and its events in one transaction |
| `lanes` | the hub sends the events of one person and one type in order, and the next one after an answer |
| `Lose` | the hub gives up after its last attempt |
| `Page` | `HubOrganizations::members` or `organizations_for_subject` |
| `StartForEvent` | `PlatformEventHandler::prepare`, which can run several times for one event |
| `Write` | `PlatformEventHandler::handle_prepared` in the transaction of the inbox receipt |
| `reads[s].event`, `IsHead` | the receipt lets only one attempt write |
| `Abort` | a crash, a timeout or a 503 |
| `fresh` | the number of the read is newer than the number of the row and of the organization |
| `Erase`, `erased` | `ProductErasure::erase` and the fence that `EventWriteGuard` reads |
| `StartForPerson` | the read after a sign-in |
| `StartListing` | the first read of an organization, and the periodic one |

## Invariants

- `RemovedStaysOut`: after the product learned that somebody is out, only newer information gives access again.
- `ErasedStaysOut`: nobody comes back after the product erased the account.
- `Converged`: with no event left to answer, access is what the hub says. After a lost event this needs a read that saw
  the same change.
- `Settles`: once the hub stops changing, access becomes what the hub says and stays so.

## Configs

State counts are distinct states.

| Config | Expect |
|---|---|
| `MemberCopy.cfg` | pass, 1.0 million states, two people, two hub changes, and the hub gives up on one event |
| `MemberCopy_three_changes_fixed.cfg` | pass, 74,000 states, one person, three hub changes, a lost event and an erasure |
| `MemberCopy_erasure_fixed.cfg` | pass, 1.2 million states, one person erases the account |
| `MemberCopy_skipped_others_fixed.cfg` | pass, 0.9 million states: a listing that an event started asks again only for the person of the event |
| `MemberCopy_settles_fixed.cfg` | pass of `Settles`, 11,000 states, one person, two hub changes and one lost event |
| `MemberCopy_revision_fixed.cfg` | pass, 1.6 million states, design `revision` with a lost event and an erasure |
| `MemberCopy_payload_fixed.cfg` | pass of `Converged` and `ErasedStaysOut`, 4,100 states: design `payload` is right in the end if no event gets lost |
| `MemberCopy_uncompared_read_current.cfg` | violation of `RemovedStaysOut`: old pages overwrite a newer row. A write of old pages after the last attempt is the same step |
| `MemberCopy_late_start_current.cfg` | violation of `RemovedStaysOut`: the read takes its number after the first page |
| `MemberCopy_mark_in_second_transaction_current.cfg` | violation of `RemovedStaysOut`: an old read writes between the row and its number |
| `MemberCopy_unmarked_removal_current.cfg` | violation of `RemovedStaysOut`: a removal without a number, because the row is gone or never existed |
| `MemberCopy_unmarked_listing_current.cfg` | violation of `RemovedStaysOut`: of two listings the older one writes last |
| `MemberCopy_no_second_read_current.cfg` | violation of `Converged`: the product answers the event although its read was too old to write |
| `MemberCopy_shared_read_current.cfg` | violation of `Converged`: an event takes the answer of a read that was already running |
| `MemberCopy_no_fence_current.cfg` | violation of `ErasedStaysOut`: the erasure only outdates the running reads, and a later one still finds the person at the hub |
| `MemberCopy_dropped_unknown_current.cfg` | violation of `Converged`: the event of an unknown organization is answered and forgotten |
| `MemberCopy_no_first_listing_current.cfg` | violation of `Converged`: the first event reads one person, and nobody asks for those who joined before |
| `MemberCopy_no_periodic_read_current.cfg` | violation of `Settles`: a lost event is never repaired |
| `MemberCopy_payload_late_event_current.cfg` | violation of `RemovedStaysOut`: a listing without the person, then the older event with the seat |
| `MemberCopy_payload_lost_event_current.cfg` | violation of `Converged`: the same, and the event of the removal gets lost |
| `MemberCopy_payload_absent_member_current.cfg` | violation of `Converged`: a listing of seat holders clears the membership of a member without a seat, and the later seat does not bring it back |
| `MemberCopy_payload_removed_seat_current.cfg` | violation of `Converged`: the end of a membership clears the seat that the seat events already set again |
| `MemberCopy_revision_no_tombstone_current.cfg` | violation of `RemovedStaysOut`: the revision of a removed person is gone, so an older read wins |

CI does not run the two configs in `residual/`. Both pass. `MemberCopy_two_people_three_changes.cfg` is the main config
with a third hub change and no lost event, 6.4 million states. `MemberCopy_two_people_settle.cfg` checks `Settles` with
two people, one hub change and one lost event. It has 49,000 states and takes a minute and a half, nearly all of it for
the liveness check. Run one by hand with `-config residual/MemberCopy_two_people_settle.cfg MemberCopy.tla`.

## Not covered

- `Settles` for two people and more than one hub change. The liveness check did not end within five minutes.
- Roles. A role is part of the answer for a person, so it is as old or as new as the access.
- A second organization. No row and no number spans two of them. A read of one person's organizations writes each one
  on its own terms.
- The return of an erased person. `EventWriteGuard` decides that, and the read after the sign-in brings the rows.
- An organization that the hub hides or closes. Its member pages answer 404, which counts as a listing of nobody.
- A hub that answers from a cache or from a replica that lags. The model needs an answer that is at least as new as the
  event.
- How often the product lists everybody, and how many people ask at once.
