# M-21 SuiteDelivery

Event deliveries of one suite link: the count of failed calls, the switch that disables the link, and the
probes that find out whether the peer is back. Several jobs of the link run at once.

## The protocol

1. A job reads the link without a lock. An enabled link lets it call. On a disabled link a job may call only as
   a probe, and it claims the probe under the row lock with the same check again.
2. A claim writes the time of the next probe first, so a probe whose process stops still counts.
3. A failed call counts against the link. A call that this side stopped, because its own circuit breaker is
   open, does not, and it gives a claimed probe back.
4. A probe is given back only when the link still carries this claim.
5. A job that finds no probe due ends for good only when the last probe has failed. It waits while the result
   of the last probe is open.
6. The time of the last failure never moves back, so a call that reports late cannot hide a newer failure.
7. A job without a due probe also waits when the next probe is due within the result time of a call, counted
   from the job's own time. Another job can have started later and given its probe back with that later time.
   For the first job the probe is then not due yet, although no call has failed since.

## What maps to what

| Model | Code |
|---|---|
| `link` | `consecutive_failures`, `next_probe_at`, `failed_probes` and `last_failure_at` of the link row |
| `at` | the `now` that a delivery takes once at its start and uses for every decision |
| `Read`, `ReadAgain` | `delivery_preflight` before the claim, and after a lost claim |
| `Claim`, `LoseClaim` | `claim_probe` of the store |
| `Defer`, `Release` | the deferred outcome and `release_probe` |
| `Waits` | `probe_wait` of the link |
| `Fail`, `Deliver` | the health update of the store after a call |
| `defer`, `refuse` in `Turned` | the job runs again later, or it ends as failed for good |
| `ResultWait`, `FirstDelay`, `MaxDelay` | `SUITE_PROBE_RESULT_WAIT`, `SUITE_FIRST_PROBE_DELAY` and `SUITE_MAX_PROBE_DELAY` |
| `LateResults` | whether a call may report later than `ResultWait` after its start |

`verdict`, `probe` and `early` exist only in the model.

## Properties

- `RefusedAfterFailure`: a job is refused for good only when the last call that should have reached the peer
  has failed.
- `OneProbeAtATime`: no two probes run within the result time.
- `DueJobWaits`: the part of `RefusedAfterFailure` for a job that began when the first probe was already due.
- `ProbesStayRare`: after a failed probe the next one waits until it is due.

## Configs

| Config | Expect |
|---|---|
| `SuiteDelivery.cfg` | pass, three jobs, jobs that run at once started at the same time |
| `SuiteDelivery_two_start_times_fixed.cfg` | pass, jobs that run at once started at different times |
| `SuiteDelivery_late_results_fixed.cfg` | pass, two jobs, `ProbesStayRare` also when a call reports late |
| `SuiteDelivery_own_time_refuses_current.cfg` | violation of `RefusedAfterFailure`: without rule 7 |
| `SuiteDelivery_due_job_refused_current.cfg` | violation of `DueJobWaits`: without rule 7, also a job that began after the first probe was due ends for good |
| `SuiteDelivery_deferral_burns_probe_current.cfg` | violation of `RefusedAfterFailure`: a stopped call keeps the probe |
| `SuiteDelivery_refuse_during_probe_current.cfg` | violation of `RefusedAfterFailure`: jobs end while the probe still runs |
| `SuiteDelivery_unlocked_claim_current.cfg` | violation of `OneProbeAtATime`: the claim does not check again under the lock |
| `SuiteDelivery_release_unchecked_current.cfg` | violation: a late release gives back the probe of another job |
| `SuiteDelivery_late_failure_current.cfg` | violation of `ProbesStayRare`: a call that outlived the result time overwrites `last_failure_at` with an older time |

## Trace validation

`tests/support/delivery_trace.rs` in `baukit-suite` runs up to three deliveries of one link at once on the real
delivery service and store. An attempt stops before it claims a probe and again at the peer. A seeded driver
lets one attempt go on at a time and chooses the answer of the peer. So the read, the claim and the result of
one job are separate lines, with steps of other jobs between them. Each line holds the link row after the step.
The line of a job also says what the job does next. The trace spec has the constants of the code, with times in
minutes.

The traces do not show these steps:

- `LoseClaim`. A job that lost its claim reads the link again in the same call, so `ReadAgain` logs both. No
  other job runs between the two.
- Two claims in the database at the same moment. The driver lets one job claim at a time, so the later one finds
  the probe claimed. `one_worker_claims_a_due_probe_and_a_delivered_probe_heals_the_link` runs four at once.
- The start time of an attempt before its first read. `Take` is a step of the driver, which gives this time to
  the service at `Read`.
- A process that stops. `Crash` cancels the attempt before the claim or during the call, but never inside a
  transaction.
- `verdict`, `probe` and `early`, which exist only in the model.

The golden traces are short schedules in the format of the test. They start with the failures that disable the
link.

| Trace | Shows |
|---|---|
| `older_attempt_waits_after_a_deferred_probe` | accepted: rule 7, the older job waits for the probe that a later attempt gave back |
| `older_attempt_loses_its_event_rejected_at_68` | without rule 7 the older job ends for good |
| `late_failure_keeps_the_newer_time` | accepted: rule 6, an abandoned probe fails after the next one |
| `late_failure_moves_the_time_back_rejected_at_70` | without rule 6 the late failure stores its older time |
| `lost_claim_waits_for_the_probe` | accepted: two jobs find the probe due, one claims it, and the other delivers later |
| `two_jobs_claim_one_probe_rejected_at_67` | a claim that does not check again |

## Limits

- `OneProbeAtATime` holds only while no call reports later than `ResultWait` after its start. A call that
  reports later than the first probe delay can disable the link again with a probe that is already due, while
  an older probe still runs. The code allows that only when the call outlives an hour and is the last of
  `SUITE_CIRCUIT_FAILURES` failures. Two probes at once lose no event.
- `RefusedAfterFailure` holds only while no job works longer than `ResultWait` after its start. A job that
  stalled longer decides with a time that is too old.
- `default_worker_config` lets one job per peer run at a time. The model also allows several, because a worker can
  have another configuration, a lease can run out, and the clocks of two hosts differ.
- Revoked links, answers with status 401, the attempt limit of a job and its lease are not modelled.
  `SuiteLink` and `JobLease` cover the last ones.
- The time is a small number of steps. `ResultWait`, `FirstDelay` and `MaxDelay` keep only their order.
