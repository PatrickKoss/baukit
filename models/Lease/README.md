# M-18 Lease

One row of a lease table and three workers. A worker claims the row, may extend its lease, and gives the
row back or finishes it. The lease can expire while the worker stalls, and then another worker takes the
row over.

Products share this model. A product names it as `model = "baukit:Lease"` in `models/protocols.toml`, and its
test runs `baukit_test::protocol::lease_conformance` against its own table. [Lease tables](../../docs/guide/lease-tables.md)
shows both.

## What maps to what

| Model | A lease table, and `LeaseStore` in `rust/crates/baukit-test/src/protocol.rs` |
|---|---|
| `live` | the deadline or due time lies in the future |
| `token` | the latest claim: a random token, an attempt number or a generation |
| `holds[w]` | the token a worker still has in memory, also after it lost the row |
| `finishes` | the row is finished or deleted |
| `Claim` | `claim`: one statement checks the deadline and writes the new token |
| `Expire` | `expire`: the deadline passes |
| `Extend`, `Release`, `Finish` | `extend`, `release`, `finish`; `accepted` is `LeaseWrite::Applied` |
| `Owns` | the token in the `WHERE` of a write |

Two workers may have the same name in the table. The model has no names, only tokens.

`Release` and `Finish` leave one thing open. After the deadline, with nobody else on the row, a store may
apply them or refuse them. Real tables do both, and neither lets two workers hold the row.

`Design = "id_only"` is a store whose writes compare the row ID and no token. `Design = "revive"` is a store
whose `extend` does not look at the deadline.

## Properties

- `WriteByLatestClaim`: the store applied no write of a claim that another claim had replaced.
- `OneFinish`: the store applied at most one finish.
- `FinishedRowHasNoLease`: nobody holds a finished row.
- `OnlyClaimStartsLease`: a row without a live lease gets one only through a claim with a new token.
- `TakeoverOnlyAfterEnd`: the token does not change while the lease is live.
- `FreeRowIsClaimed`: a free, unfinished row is claimed or finished in the end.

## Configs

| Config | Expect |
|---|---|
| `Lease.cfg` | pass |
| `Lease_id_only_current.cfg` | violation of `WriteByLatestClaim` |
| `Lease_revive_current.cfg` | violation of `OnlyClaimStartsLease` |

`MaxClaims = 4` bounds the claims won in one run.

## Counterexamples

Writes by ID: w1 claims the row and stalls. The lease expires and w2 claims the row. w1 wakes up and releases it by
ID, which frees the row that w2 works on. w3 claims it, and two workers do the same work.

Extend without the deadline: w1 claims the row and the lease expires. w1 extends it. The row looked free to
every other worker until then, so nothing that relies on the deadline holds any more.

## How it differs from JobLease

[JobLease](../JobLease/README.md) models the job queue of `baukit-jobs`. It has an attempt cap, cancellation, a sweep
and claims that commit after their timeout, and it refuses every write after the deadline. A product's own
table has none of these, so a store that conforms to Lease would fail JobLease, and the check of one row would drag
along seven more actions. Lease holds only the steps that all lease tables share.

## Trace validation

`LeaseTrace.tla` checks the calls on one row against the fixed design. Nothing is silent. `live` and `finished`
are the row after the call. A write that hit no row may leave them out.

The driver is `rust/crates/baukit-test/tests/lease_trace.rs`. It runs seeded schedules of three workers against
three PostgreSQL tables, one with a random token, one with an attempt counter and one that holds a single row,
and also writes with leases a worker has lost.

Goldens in `traces/`: `takeover_refuses_late_writes.ndjson` and `release_after_expiry_frees_row.ndjson` are accepted.
`stale_release_frees_newer_claim_rejected_at_4.ndjson` and `extend_revives_expired_lease_rejected_at_3.ndjson` are the
two counterexamples. `claim_of_live_lease_rejected_at_2.ndjson` is a claim that ignores the deadline,
`applied_finish_without_row_rejected_at_2.ndjson` leaves out the row of an applied write, and
`missing_won_invalid_at_1.ndjson` leaves out a required key.
