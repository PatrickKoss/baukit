# Continuity result records

`result-v1.schema.json` describes the record a recovery measurement writes. The platform e2e
suites `postgres-failover` and `backup-restore` produce one each through
`deploy/platform/e2e/continuity.py`, into `continuity/<suite>.json` under the run's artifacts
directory (`BAUKIT_E2E_ARTIFACTS`, default `.ci-gate/platform-e2e`).

- `rto.achieved_seconds` runs from the moment the suite breaks the database to the first
  acknowledged write (failover) or the verified restore (backup-restore).
- `rpo.achieved_seconds` is the commit time of the last write the client saw acknowledged before
  the outage minus the commit time of the newest of those writes still present afterwards. Zero
  means no acknowledged write was lost.
- `passed` is false when either value exceeds its target, and the suite then fails.

Signing the record and collecting it with `baukit evidence` comes with CP-9. A change to a field
is a new `v2` schema, not an edit of this one.
