# ADR 0039: Processes read secrets from mounted files and follow changes without a restart

## Status
Accepted, 2026-12-12.

## Context
A process that reads a secret once at startup needs a restart for every rotation. People then rotate
rarely, and a credential that lives for an hour is not usable at all. Kubernetes updates a mounted Secret
in a running pod, but it never changes an environment variable of a running process.

A reload adds its own risks. A process can read half of an update, mix two versions of a key pair, or
replace a working value with a broken one.

## Decision
- A configuration field that may change at runtime has the type `baukit_config::LiveSecret`. Its
  `current()` returns the value with a generation number, so a user of the value can tell a new one from
  the old one. `LiveSecretGroup` reads values that belong together, such as a certificate and its key,
  from one reload. `LiveSecret::fixed` wraps a value that never changes.
- `ConfigLoader::load_reloadable` returns the configuration and a `SecretReloader`. Only values from
  files in `<PREFIX>_SECRETS_DIR` follow a change. An environment variable for the same key wins and
  stays as it is. `ConfigLoader::load` gives values that never change.
- A poll resolves the volume's `..data` link once and reads the live files of that version. It
  deserializes and validates the configuration with the new values, as startup does, then publishes all
  of them or none.
- `baukit_runtime::reload_secrets` polls every 10 seconds as the supervised loop `secret_reload`. When a
  poll fails, the old values stay in use and the process stays ready. `secret_reload_rejected` is `1`
  until the files are good again, `secret_reloads_total` counts both outcomes, and the log names the
  reason once.
- The chart mounts secrets as files by default (`config.secretDelivery: files`) and never with
  `subPath`, which would stop the updates. `env` stays for processes that cannot read files. It has no
  reload.
- `serviceAccount.projectedToken` gives the API and the worker a short-lived token for one service
  outside the API server.

Polling won over inotify because watches share a per-user limit on the host, and a host that ran out of
them broke runs. Only secrets reload. Reloading every setting would add states that no one asked for.
Failing readiness on a bad file would take down pods that still work with the old value.

## Enforced by
- `a_swap_between_two_reads_never_mixes_versions`, `readers_never_see_a_torn_pair` and
  `a_version_deleted_during_a_poll_is_read_again_from_the_new_one` in
  `rust/crates/baukit-config/src/tests/live_secrets.rs`, and
  `a_broken_file_is_one_incident_and_leaves_the_process_ready` in
  `rust/crates/baukit-runtime/src/tests_secret_reload.rs`. Gate step `rust-tests`.
- `a_rotated_admin_token_works_without_a_restart` in `templates/backend/backend/tests/log_level_mount.rs`
  runs in the generated fixtures.
- `scripts/test_chart_secret_volumes.py` rejects a `subPath` mount and checks which pods get the
  projected token.
- The Kyverno policy `disallow-secrets-in-env` reports `env` delivery on the platform.
- The platform e2e suite `deploy/platform/e2e/tests/secret-reload` rotates a mounted Secret.
- The alerts `BaukitSecretReloadRejected` and `BaukitCredentialExpiring` fire when a rotation stalls.

## Consequences
A rotation takes as long as the Secret needs to reach the pod, plus at most one poll. Products type each
such field as `LiveSecret` and ask for the current value on each use.

A key ring in the configuration still needs a restart, unlike the data keys of
[ADR 0042](0042-managed-data-keys.md). So does a secret file that did not exist at startup. Secret files
outside a Kubernetes volume have no `..data` link, so a poll can meet a half-finished update. A pod that
starts while the files are broken does not start.

## History
- 2026-12-12: accepted. Until then every secret was read once at startup and a rotation needed a restart.
