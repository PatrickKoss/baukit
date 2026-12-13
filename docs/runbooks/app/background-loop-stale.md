# BaukitBackgroundLoopStale

## Meaning

A background loop has not finished a pass for more than three of its intervals plus five minutes, and
that lasted ten minutes. The alert counts from the last success. A loop that never succeeded counts
from its start. The alert looks at every loop that runs through `baukit_runtime::supervised_loop`.

## Impact

It depends on the loop, which the alert names in `loop`:

| Loop | What stops |
|---|---|
| `secret_reload` | The process keeps the secrets it has and does not see a rotated one. |
| `database_credentials` | New connections keep using the last loaded database login. |
| `identity_provider_probe` | `/readyz` shows an old result for the identity provider. |
| `platform_erasure_reports` | The hub does not learn that an erasure finished. |
| `browser_session_key_rotation` | No data key rotates, and a new root key wraps nothing. |
| `browser_session_key_refresh` | The process reads a new data key only when it meets a row sealed with it. |

The service registers other loops under its own names.

## First checks

The alert's own signal, for each pod. One pod means a stuck process, all pods mean a shared cause:

```promql triage id=loop-age expect="> 0"
max by (instance, loop) (time() - background_loop_last_success_timestamp_seconds{service="<service>", environment="<environment>"})
```

How often the loop should succeed:

```promql
max by (loop) (background_loop_interval_seconds{service="<service>", environment="<environment>"})
```

How long the loop has run. A loop that is in this answer and not in the first one never succeeded:

```promql
max by (instance, loop) (time() - background_loop_started_timestamp_seconds{service="<service>", environment="<environment>"})
```

Each failed pass logs a warning with `loop_name`. The error text is at `debug`. A store of baukit that loses
the database error logs it itself, as `platform storage failed` or `data subject storage failed` at `warn`:

```logql
{service="<service>", environment="<environment>"} | json | message="background loop iteration failed"
```

## Fix

- The log has failed passes: fix their cause. The loop tries again at its next interval and needs no
  restart.
  - `secret_reload`: follow [BaukitSecretReloadRejected](secret-reload-rejected.md).
  - `identity_provider_probe`: follow
    [BaukitIdentityProviderUnavailable](identity-provider-unavailable.md).
  - A data key rotation: check `data_key_unopenable_keys` first, then the database. See
    [BaukitDataKeyUnopenable](data-key-unopenable.md).
- The log has no failed pass: one pass hangs. Restart the affected pods, and give the call that hung a
  timeout.
- Passes succeed but take longer than three intervals: the interval is too short for the work. Change it
  in the `LoopSpec`.

The age in the first query falls to about one interval after the next success.

## Escalation

Product team. Include the platform team when the log names the database or the secret files.
