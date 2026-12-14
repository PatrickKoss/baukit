# Startup configuration checks

`baukit-config` names keys that nothing reads, and refuses a missing or local address of PostgreSQL and
Redis outside local. A new gate step loads the configuration of every overlay before a deployment.

## Keys that nothing reads

An environment variable or secret file under `<PREFIX>__` that no field reads, such as a misspelled name
or a setting that a release removed, is in `BaukitConfig::unknown_keys`. The process still starts.
`ServiceInfo::log_startup` writes one warning with the names and never the values.

- `log_startup` takes `&BaukitConfig<T>`. Pass the loaded configuration, not a part of it or a string.
  A process that does not call it has no warning, so call it or log `config.unknown_keys` yourself.
- A struct literal of `BaukitConfig` that does not end in `..` adds
  `unknown_keys: UnknownKeys::default()`.
- `<PREFIX>__ENVIRONMENT` with two underscores counts as unknown. baukit reads `<PREFIX>_ENVIRONMENT`.
- When code of your own reads a variable under the prefix, declare it in `config_loader`:

  ```rust
  loader.read_elsewhere("content.seed_on_start", "the seed command reads the variable itself")
  ```

  The path can name a section. All processes that share `config_loader` and `ProductConfig` know the same
  keys, so a setting of the worker causes no warning in the API.

Serde cannot tell a skipped key below a flattened field or inside a tagged enum without
`deny_unknown_fields`. Such a key causes no warning.

## Addresses of PostgreSQL and Redis

Outside local the process stops at startup in these cases:

- `database.url`, `database.listen_url` or `rate_limit.redis_url` is set to `localhost`, `127.0.0.0/8`,
  `::1`, an unspecified address or a URL without a host.
- The `database` section exists without a `url`.
- The process declares with `requires_database()` or `requires_redis()` that it needs the address, and no
  file or variable sets it.

Declare the needs in each binary, because a migration needs no Redis:

```rust
let (config, secrets) = config_loader(environment)?
    .requires_database()
    .requires_redis()
    .load_reloadable()?;
```

Every process that uses `RedisRateLimitStore` needs the second call. Without it, a lost Redis URL falls
back to the default on localhost.

A proxy in the same pod is a good reason for a local address. Say so in `config_loader`:

```rust
loader.allow_outside_local("database.url", "the database proxy runs in the same pod")
```

A test that loads a staging or production configuration with a local address needs another host name.
A QA stack on one machine that runs as `testing` with PostgreSQL and Redis on `127.0.0.1` no longer starts. Run
it as `local`.

The snapshot `backend/tests/snapshots/config_loader__effective_changes.snap` now shows that staging and
production refuse an empty `[database]` section. Accept it with
`INSTA_UPDATE=always cargo test --test config_loader effective_configuration` and read the diff. With one
test program per crate the file is `integration__config_loader__effective_changes.snap`, and the arguments are
`--test integration config_loader::effective_configuration`.

## Check the configuration of the overlays

Each product binary takes `--check-config`. It loads the configuration, fails on a key that nothing reads,
and exits before it connects to anything. Add it after the load in every binary that a pod runs:

```rust
if env::args().any(|argument| argument == CHECK_CONFIG_FLAG) {
    return Ok(config.unknown_keys.reject()?);
}
```

The strict gate's `deploy-config` step renders each overlay and runs the binary of each container that gets
`<PREFIX>_ENVIRONMENT`, with that container's variables and placeholder secrets. It comes with the template's
`scripts/quality-gate.sh`. Add it to `"deploy/**"` in `[quality.affected]` of `baukit.toml`:

```toml
"deploy/**" = ["deploy-values", "deploy-config"]
```

A secret that needs another format than the built-in placeholder gets one in `deploy/config-check.toml`.
The value must not be a real secret:

```toml
[placeholders]
MYAPP__PUSH__SENDER = "mailto:placeholder@example.com"
```

The first run lists the keys to delete from the overlays and Secrets.

## The issuer of Clerk and WorkOS in every process

Every process of a Clerk or WorkOS product validates `auth.issuer`, but the overlays set it only in
`api.env`, so the migration Job and the worker stopped at startup. Move `<PREFIX>__AUTH__ISSUER`,
`<PREFIX>__AUTH__JWKS_URI` and `<PREFIX>__AUTH__CLIENT_ID` to `config.overrides` in both
`environment.yaml` files, without `<PREFIX>__`. The new `deploy-config` step finds this.

## Redis in the overlays with sign-in

The API of a product with sign-in does not start in a cluster without a Redis URL. List
`backing/redis-dedicated` or `backing/redis-shared` under `components` in both overlays. The template
left it out for products without a web app, and in production for Clerk and WorkOS.
