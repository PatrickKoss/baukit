# baukit-config

`baukit-config` loads a service's configuration from defaults, an optional file, and environment
variables, validates the whole document before the process starts, and keeps secrets out of logs.
Products define their own fields and invariants; the crate supplies the standard sections and the
loading order.

## Fail at startup, not at 3am

The failure this crate is built to prevent is a service that boots happily with a missing or
nonsensical setting and only discovers it when the first request needs it. `ConfigLoader::load`
deserializes and validates everything up front, so a bad value stops the process while a human is
still watching the deploy.

`Validate` returns every problem at once rather than the first one. Fixing five typos across five
restarts is a worse loop than fixing five typos once.

```rust,no_run
use baukit_config::{BaukitConfig, ConfigLoader, Environment, Validate, ValidationErrors};
use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default)]
struct ProductConfig {
    catalog_url: Option<String>,
}

impl Validate for ProductConfig {
    fn validate(&self) -> Result<(), ValidationErrors> {
        Ok(())
    }
}

let config: BaukitConfig<ProductConfig> =
    ConfigLoader::new("myapp", Environment::Local)?.load()?;
# Ok::<(), baukit_config::LoadError>(())
```

`load` layers the serialized `ProductConfig::default()` under the local file and the environment, so
a key you leave unset keeps the product's own default at every nesting level. Setting
`MYAPP__SUITE__ALLOW_LOOPBACK=true` no longer resets the rest of `suite` to the section type's
`Default`. The product type therefore derives `Serialize`. Secret fields do not serialize: mark
them `#[serde(skip_serializing)]` and they fall back to their serde default. `None` values and
keys under the standard sections are left out of the default layer. Environment keys arrive
lowercased, so a field renamed to a mixed-case key works from defaults and the file only.

Product fields flatten into the top level of the document, next to the standard `http`, `ops`,
`database`, `rate_limit`, `telemetry`, and `shutdown` sections. `database` is `Option`, so a
service with no database omits the section instead of configuring one it never opens.

`database.url` carries the login unless `database.credentials` sets one. Its `method` is `url`,
`password` with `username` and `password`, or `client_certificate` with `username`, `cert` and `key`
as PEM text. With the last two, validation refuses a URL that also has a user or password. All of
these are `LiveSecret`.

The `database` section also carries PostgreSQL session timeouts and pool lifetimes, all in integer
seconds: `statement_timeout` (29), `lock_timeout` (5), `idle_in_transaction_session_timeout` (60),
`max_lifetime` (1800) and `idle_timeout` (600). Each must be non-zero, and validation rejects a
`statement_timeout` that is not below `http.request_timeout`.

## Layering

Four layers apply in order, each overriding the last:

1. serde defaults from the config types
2. an optional local file, `config/local.toml` unless you change it
3. the files in the directory that `<PREFIX>_SECRETS_DIR` names
4. environment variables

Environment variables use the application prefix and a double underscore for nesting, so
`MYAPP__HTTP__PORT=8080` sets `http.port`. The prefix is derived from the application name, with
`-` becoming `_`; a name with characters outside ASCII letters, digits, `_`, and `-` is a
`LoadError::InvalidPrefix` rather than a silently mangled prefix.

Secret files keep credentials out of the process environment. Name each file like the variable it
replaces, for example `MYAPP__DATABASE__URL`. The loader takes the whole file as the value, including
a trailing newline, and ignores files without the prefix. With `MYAPP_SECRETS_DIR` set, a missing
directory or an unreadable file fails the load. The `baukit-app` chart sets the variable and mounts the
directory when `config.secretDelivery` is `files`.

A `.env` file is read only when the loader's environment is `Environment::Local`. Deployed processes
get their environment from the orchestrator, and a stray `.env` on a production image must not be
able to change what the service does.

Collections use JSON array syntax:

```sh
MYAPP__HTTP__CORS_ALLOWED_ORIGINS='["https://app.example.com"]'
```

`http.cors_allowed_origins` is registered for you. Declare product collection fields with
`ConfigLoader::environment_collection`, otherwise the value arrives as a string.

Scalar environment values keep their exact source strings, including ones that look numeric. That
matters for secrets: an API key of `0123` must not be parsed into `123` on its way to the provider.

Durations in the standard sections deserialize from integer seconds.

`http.hsts_max_age` (seconds) sets the `Strict-Transport-Security` max-age. Omitted, it is off in
`local` and one year elsewhere; `0` turns it off.

## Settings that relax a check

Name a setting that turns a check off `allow_...`. The loader refuses to start in every
environment but `local` while such a product setting is true, at any nesting level, and names it in the error:

```text
product.suite.allow_loopback: must not be true outside local, unless `allow_outside_local` gives a reason
```

If the product needs one there, register it with the reason:

```rust
use baukit_config::{ConfigLoader, Environment};

let loader = ConfigLoader::new("myapp", Environment::Production)?.allow_outside_local(
    "auth.allow_missing_azp",
    "the native app sends no Origin, so the provider leaves azp out of its tokens",
);
# Ok::<(), baukit_config::LoadError>(())
```

## Keys that nothing reads

An environment variable or secret file under the prefix that no field reads does not stop the process.
`BaukitConfig::unknown_keys` names it, without the value, and `baukit_runtime::ServiceInfo::log_startup`
logs one warning. `unknown_keys.reject()` turns the names into an error, for a check before a deployment.
`CHECK_CONFIG_FLAG` is the flag that the generated binaries use for it.

Several processes can share one prefix. When other code reads a key, declare it with the reason:

```rust
use baukit_config::{ConfigLoader, Environment};

let loader = ConfigLoader::new("myapp", Environment::Production)?
    .read_elsewhere("content.seed_on_start", "the seed command reads the variable itself");
# Ok::<(), baukit_config::LoadError>(())
```

Serde hides a skipped key below a flattened field, or inside a tagged enum without
`deny_unknown_fields`. Such a key is not reported.

## Addresses of PostgreSQL and Redis

Outside local, loading fails when `database.url`, `database.listen_url` or `rate_limit.redis_url` points at
`localhost`, a loopback address or no host. `requires_database()` and `requires_redis()` also make the
address mandatory there. Call them in each process that uses the service:

```rust
use baukit_config::{ConfigLoader, Environment};

let loader = ConfigLoader::new("myapp", Environment::Production)?
    .requires_database()
    .requires_redis()
    .allow_outside_local("database.url", "the database proxy runs in the same pod");
# Ok::<(), baukit_config::LoadError>(())
```

The last line is the exception for a proxy beside the process. It allows an address on this host, such as a
port-forward for an operator command, but a required address must still be set.

## Test the configuration

The `test-support` feature has two checks. Enable it under `[dev-dependencies]` only.

`effective_config::<ProductConfig>(config_loader)` returns the configuration that the process runs
with as two texts. `settings` has one `path = value` line per setting in local. `changes` lists what
differs in staging and production. It also says what each section changes when it is present but
empty, because such a section takes the defaults of its own type and can lose the ones your product
sets. Compare both with snapshots, and a changed default shows up in review. The text comes from `Debug`, so
every `Secret` and `LiveSecret` prints `[redacted]`.

`EnvironmentKeys::new(loader).check::<ProductConfig>()` sets every key through its environment
variable and fails unless it reads back as the same value from a file. It derives the keys from the
config types. `.sample(path, json)` supplies a value where the type accepts only certain ones, and
`.exempt(path, reason)` leaves a key out. A sample or an exemption that names no key fails.
`environment` is left out, since the process chooses it before it loads the rest.

Neither check reads the `.env` file, the variables or the secrets directory of the machine it runs on.

## Secrets

Wrap a secret in `Secret<T>`. Its `Debug` and `Display` both print `[redacted]`, and the inner value
is zeroized on drop.

```rust
use baukit_config::Secret;

let token = Secret::new(String::from("s3cr3t"));
assert_eq!(format!("{token:?}"), "[redacted]");
let _exposed = token.expose();
```

Reading the value is spelled `expose` on purpose. `secret.expose()` is greppable in review;
`secret.get()` or a `Deref` would not be. The point is that revealing a secret has to be a visible
choice in the diff rather than something a `{:?}` in a log line does by accident.

## Secrets that change without a restart

Give a field the type `LiveSecret` and load the configuration with `load_reloadable`. The field then
follows its file in the secrets directory.

```rust,no_run
use baukit_config::{
    BaukitConfig, ConfigLoader, Environment, LiveSecret, PollOutcome, Validate, ValidationErrors,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default)]
struct ProductConfig {
    #[serde(skip_serializing)]
    api_key: Option<LiveSecret>,
}

impl Validate for ProductConfig {
    fn validate(&self) -> Result<(), ValidationErrors> {
        Ok(())
    }
}

let (config, reloader): (BaukitConfig<ProductConfig>, _) =
    ConfigLoader::new("myapp", Environment::Production)?.load_reloadable()?;

match reloader.poll() {
    PollOutcome::Unchanged => {}
    PollOutcome::Changed(files) => println!("now using new values from {files:?}"),
    PollOutcome::Rejected(reason) => println!("kept the old values: {reason}"),
}
if let Some(api_key) = &config.product.api_key {
    let version = api_key.current();
    let (_value, _generation) = (version.expose(), version.generation());
}
# Ok::<(), baukit_config::LoadError>(())
```

Call `current()` each time you send the secret. An adapter that keeps connections open compares
`generation()` with the one it connected with. `reread()` polls at once, for a caller whose secret was
just refused.

Only `LiveSecret` fields reload. A value from the environment, the local file or a default never
changes, and neither does a plain `Secret` or any other setting. `load` returns `LiveSecret` fields
that never change.

A poll checks the new secrets like startup does, together with the settings that startup read. If a
file is missing, unreadable or blank, or validation fails, every secret keeps its old value and
`poll` returns `Rejected`. The reason names the file or the field and never contains a value, so it
leaves out the message of a product's own check. At startup the same problems stop the process, and
there the message of the check is shown.

A file that did not exist at startup has no effect until a restart, and deleting a live file is
rejected. For a secret that is only sometimes needed, such as the previous value of a webhook secret,
always mount the file and give it the current value while no rotation runs.

Read secrets that belong together through a `LiveSecretGroup`. Two separate `current()` calls can
fall on both sides of a reload.

```rust
use baukit_config::{LiveSecret, LiveSecretGroup, Secret};

let username = LiveSecret::fixed(Secret::new("app".to_owned()));
let password = LiveSecret::fixed(Secret::new("s3cr3t".to_owned()));
let login = LiveSecretGroup::new([username, password])?;

let current = login.current();
let [_username, _password] = current.expose();
let _generation = current.generation();
# Ok::<(), baukit_config::SecretGroupError>(())
```

With a Kubernetes volume, a poll reads all files from one version of the volume. In a directory of
plain files, such as on a development machine, it reads each file on its own. Replace such a file by
renaming a finished one over it, and expect that a poll can see one file of a pair before the other.

## Scope

The crate does not fetch from a secret manager, and it starts no thread or timer. The process decides
when to call `poll`, which does blocking file I/O. Environment and log-format vocabulary comes from
`baukit-core` and is re-exported here, so configuration and telemetry cannot disagree about what
`production` means.
