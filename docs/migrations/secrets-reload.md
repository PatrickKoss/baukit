# Secrets that reload without a restart

The next release after 0.44 mounts secrets as files by default and lets a running process pick up a
changed admin token or platform receiver secret.

## Chart: `config.secretDelivery` defaults to `files`

A release that sets `config.secretDelivery` does not change. Products from `baukit new` set `files`.

Without the setting, the upgrade moves the API, worker, migration and seed secrets from environment
variables to files in `/etc/baukit/secrets`. Check each environment before you upgrade the chart:

1. Does every image it pins read `<PREFIX>_SECRETS_DIR`, and does every key of
   `config.existingSecretRefs` start with `<PREFIX>__`? Then do nothing.
2. Otherwise set `config.secretDelivery: env` in the values of that environment. Remove it when the
   environment runs an image that reads the files.

An image that cannot read the files starts without its secrets, so the rollout fails its probes or the
migration Job fails. The old pods keep serving.

With `env` a changed secret still needs a restart.

## Rust: types that changed

| Item | Before | After |
|---|---|---|
| `baukit_config::OpsConfig::admin_token` | `Option<Secret<String>>` | `Option<LiveSecret>` |
| `baukit_ops::log_level::log_level_router` and `audited_log_level_router`, token | `Secret<String>` | `LiveSecret` |
| `baukit_ops::jobs_admin::requeue_failed_jobs_router`, token | `Secret<String>` | `LiveSecret` |
| `baukit_suite::platform::PlatformConfig::receiver_secret` and `previous_receiver_secret` | `Option<Secret<String>>` | `Option<LiveSecret>` |
| `baukit_suite::platform::PlatformReceiver::new`, both secrets | `Secret<String>` | `LiveSecret` |
| `baukit_config::RateLimitConfig::redis_url` | `Secret<String>` | `LiveSecret` |

Wrap a value that never changes, such as one in a test, as `LiveSecret::fixed(secret)`.

A `LiveSecret` refuses a blank value. Startup fails when `<PREFIX>__OPS__ADMIN_TOKEN` or a receiver
secret is set but empty. Remove the setting to turn the route off.

## Load with a reloader

Load the configuration with `load_reloadable` in the API and in the worker, and run one supervised
`reload_secrets` in each process:

```rust
let (config, secrets) = config_loader(environment)?.load_reloadable()?;

tasks.spawn(
    "secret-reload",
    RestartPolicy::Restart { max_restarts: 3 },
    move || {
        let (secrets, shutdown) = (secrets.clone(), shutdown.child_token());
        async move { reload_secrets(secrets, &shutdown).await }
    },
);
```

A process that keeps `load()` works as before and needs a restart for a changed secret. A product from
the template copies `spawn_secret_reload` from `backend/crates/<app>-bin/src/lib.rs`, and the calls in
`bin/api.rs` and `bin/worker.rs`. It also changes its own `worker.admin_token` field to `LiveSecret`.

Only `LiveSecret` fields reload. OAuth client secrets are `LiveSecret`s too, see
[oauth-client-auth.md](oauth-client-auth.md). So are the database URL and login. A pool follows them
when `baukit_ops::refresh_credentials` runs for it. A product from the template copies
`connect_database` from `backend/crates/<app>-bin/src/lib.rs`, replaces
`baukit_ops::connect_with_backoff` with it in `bin/api.rs` and `bin/worker.rs`, and creates the
`TaskSupervisor` before it connects. The root key of the data keys reloads too, see
[managed-data-keys.md](managed-data-keys.md).

## Keep the previous value mounted

A file that does not exist at startup has no effect until a restart. Set
`platform.receiverSecretRef.previousKey`, keep that key in the Secret at all times, and give it the same
value as the current key outside a rotation. Do the same for the previous value of your own webhook
secrets. Add the key to the Secret before you name it in `previousKey`, because a pod does not start while
the key is missing. [platform-receiver.md](../platform/platform-receiver.md) has the rotation steps.
