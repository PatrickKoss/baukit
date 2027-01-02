# Changelog

All notable changes to `baukit-runtime` are documented here.

## [Unreleased]

## [0.56.0] - 2027-01-02

## [0.55.0] - 2026-12-31

## [0.54.0] - 2026-12-31

## [0.53.0] - 2026-12-29

## [0.52.0] - 2026-12-25

### Fixed

- Each iteration of `supervised_loop` starts a trace of its own. Before, a loop started inside a span put every iteration into one trace that never ended.

### Added

- Feature `sqlx-postgres` with the module `answer_limit`: `answered`, `answered_on` and `in_transaction` end background work when PostgreSQL stops answering, and `ANSWER_LIMIT` is 35 seconds. sqlx waits without a limit, so a loop stood still after the network dropped a connection. With `answered_on` and `in_transaction` the server also ends the statement, and the connection keeps its place in the pool until the server answered.
- `catch_panic` turns a panic of a future into the value `Panicked`. `join_failure` names a `JoinError` as `panicked` or `cancelled`, without the text of the panic.

### Changed

- The log lines of supervised tasks and the text of `ListenerPairError::Task` no longer contain the text of a panic, because it can hold user data. Change alerts and log queries that match it.

## [0.51.4] - 2026-12-23

## [0.51.3] - 2026-12-20

## [0.51.2] - 2026-12-20

## [0.51.1] - 2026-12-19

## [0.51.0] - 2026-12-18

## [0.50.0] - 2026-12-17

## [0.49.3] - 2026-12-17

## [0.49.2] - 2026-12-16

## [0.49.1] - 2026-12-16

## [0.49.0] - 2026-12-15

## [0.48.0] - 2026-12-14

## [0.47.1] - 2026-12-14

## [0.47.0] - 2026-12-14

## [0.46.0] - 2026-12-14

### Changed

- Breaking: `ServiceInfo::log_startup` takes a `baukit_config::BaukitConfig`. It logs one warning that
  names the keys of the environment and the secrets directory that nothing reads.

## [0.45.0] - 2026-12-13

### Added

- `reload_secrets` polls the secret files of a configuration every 10 seconds, logs each change and
  each rejected reload once, and records `secret_reloads_total{outcome}`, `secret_reload_rejected` and
  `secret_reload_last_success_timestamp_seconds`. A rejected reload does not change readiness.
- `supervised_loop` records `background_loop_started_timestamp_seconds{loop}` and
  `background_loop_interval_seconds{loop}` when the loop starts.

## [0.44.0] - 2026-12-12

- `serve_tls`, behind the off-by-default `tls` feature, serves a router over TLS with the limits, connect info and drain of `serve`. The handshake is bounded by the header read timeout, holds a connection slot and ends at shutdown. The caller builds the `rustls::ServerConfig` and picks the crypto provider.

## [0.43.2] - 2026-12-12

## [0.43.1] - 2026-12-12

## [0.43.0] - 2026-12-11

## [0.42.0] - 2026-12-11

- `serve_listener` serves one router until a `ShutdownToken` fires, for processes with a single listener.

## [0.41.1] - 2026-12-08

## [0.41.0] - 2026-12-07

## [0.40.0] - 2026-12-06

## [0.39.0] - 2026-12-05

- Breaking: `supervised_loop` records `background_loop_last_success_timestamp_seconds{loop}` under that fixed name, so the metric is part of the catalog and on the shared dashboard. `LoopSpec::new` takes only the loop name and the interval, and `LoopSpec::metric_name` is gone.

## [0.38.0] - 2026-12-04

## [0.37.0] - 2026-12-03

## [0.36.1] - 2026-12-02

## [0.36.0] - 2026-12-01

- Add `supervised_loop` and `LoopSpec`, which record `<prefix>_loop_last_success_timestamp_seconds{loop}`. Add `ServiceInfo::log_startup`, `ListenerKind::as_str`, listener address and drain start and end lines, and carry the spawning span into spawned tasks.

## [0.35.1] - 2026-12-01

## [0.35.0] - 2026-12-01

## [0.34.1] - 2026-11-29

## [0.34.0] - 2026-11-29

## [0.33.0] - 2026-11-28

## [0.32.0] - 2026-11-27

- Listeners now serve through hyper-util with a timer. New `ServerOptions` bounds every connection: a 10 s header read timeout, a 60 s idle timeout and at most 4096 open connections. Use `serve` for a single listener or `serve_listener_pair_with_options` with `ServeOptions` for the API and ops pair. `serve_listener_pair` and `serve_listener_pair_with_shutdown_order` keep their signatures.
- New `DrainBudget` and `DrainBudgetError`. `DrainBudget::new(drain_timeout, request_timeout)` refuses a drain timeout that cannot fit one full request plus the flush reserve (`DEFAULT_FLUSH_RESERVE`, 3 s). `ShutdownToken::with_budget` builds a token from it. The listener drain, supervised tasks and `run_during_drain` stop when only the reserve is left, and `ShutdownToken::run_flush` may use the reserve.

## [0.31.0] - 2026-11-26

### Changed

- Listeners serve with `ConnectInfo<SocketAddr>`, so the IP rate-limit scope sees the socket peer. Custom servers must call `into_make_service_with_connect_info::<SocketAddr>()` themselves. See `docs/migrations/rate-limit-client-ip-and-buckets.md`.

## [0.30.6] - 2026-11-26

## [0.30.5] - 2026-11-26

## [0.30.4] - 2026-11-25

## [0.30.3] - 2026-11-24

## [0.30.2] - 2026-11-24

## [0.30.1] - 2026-11-24

## [0.30.0] - 2026-11-23

## [0.29.0] - 2026-11-23

## [0.28.8] - 2026-11-22

## [0.28.7] - 2026-11-22

## [0.28.6] - 2026-11-22

## [0.28.5] - 2026-11-22

## [0.28.4] - 2026-11-19

## [0.28.3] - 2026-11-19

## [0.28.2] - 2026-11-18

## [0.28.1] - 2026-11-18

## [0.28.0] - 2026-11-17

## [0.27.4] - 2026-11-17

## [0.27.3] - 2026-11-17

## [0.27.2] - 2026-11-17

## [0.27.1] - 2026-11-17

## [0.27.0] - 2026-11-17

## [0.26.7] - 2026-11-17

## [0.26.6] - 2026-11-17

## [0.26.5] - 2026-11-17

## [0.26.4] - 2026-11-16

## [0.26.3] - 2026-11-16

## [0.26.2] - 2026-11-16

## [0.26.1] - 2026-11-16

## [0.26.0] - 2026-11-16

## [0.25.2] - 2026-11-13

## [0.25.1] - 2026-11-13

## [0.25.0] - 2026-11-13

## [0.24.0] - 2026-11-12

## [0.23.0] - 2026-11-12

## [0.22.0] - 2026-11-11

## [0.21.0] - 2026-11-10

## [0.20.0] - 2026-11-10

## [0.19.2] - 2026-11-08

## [0.19.1] - 2026-11-08

## [0.19.0] - 2026-11-07

## [0.18.3] - 2026-11-07

## [0.18.2] - 2026-11-06

## [0.18.1] - 2026-11-05

## [0.18.0] - 2026-11-05

## [0.17.1] - 2026-11-03

## [0.17.0] - 2026-11-02

## [0.16.0] - 2026-11-02

## [0.15.0] - 2026-11-02

## [0.14.1] - 2026-11-01

## [0.14.0] - 2026-11-01

- Breaking: the `Shutdown` alias for `ShutdownToken` is gone. The train takes a minor bump.

## [0.13.0] - 2026-10-31

## [0.12.2] - 2026-10-31

## [0.12.1] - 2026-10-31

## [0.12.0] - 2026-10-30

## [0.11.3] - 2026-10-28

## [0.11.2] - 2026-10-28

## [0.11.1] - 2026-10-24

## [0.11.0] - 2026-10-22

## [0.10.32] - 2026-10-21

## [0.10.31] - 2026-10-20

- Release the coordinated baukit 0.10.31 train.

## [0.10.30] - 2026-10-20

- Release the coordinated baukit 0.10.30 train.

## [0.10.29] - 2026-10-15

## [0.10.28] - 2026-10-14

## [0.10.27] - 2026-10-14

## [0.10.26] - 2026-10-13

## [0.10.25] - 2026-10-13

## [0.10.24] - 2026-10-13

## [0.10.23] - 2026-10-12

## [0.10.22] - 2026-10-12

## [0.10.21] - 2026-10-12

## [0.10.20] - 2026-10-12

## [0.10.19] - 2026-10-11

## [0.10.18] - 2026-10-11

## [0.10.17] - 2026-10-11

## [0.10.16] - 2026-10-11

## [0.10.15] - 2026-10-11

## [0.10.14] - 2026-10-11

## [0.10.13] - 2026-10-10

## [0.10.12] - 2026-10-10

## [0.10.11] - 2026-10-10

## [0.10.10] - 2026-10-10

## [0.10.9] - 2026-10-10

## [0.10.8] - 2026-10-09

## [0.10.7] - 2026-10-09

## [0.10.6] - 2026-10-09

## [0.10.5] - 2026-10-08

## [0.10.4] - 2026-10-08

## [0.10.3] - 2026-10-08

## [0.10.2] - 2026-10-08

## [0.10.1] - 2026-10-08

## [0.10.0] - 2026-10-08

## [0.9.0] - 2026-10-07

## [0.8.0] - 2026-10-07

## [0.7.4] - 2026-10-06

## [0.7.3] - 2026-10-05

## [0.7.2] - 2026-10-04

## [0.7.1] - 2026-10-04

## [0.7.0] - 2026-10-04

### Changed

- Use caret requirements for third-party Rust dependencies so products can take compatible
  updates. Keep Baukit crate versions exact.

## [0.6.0] - 2026-10-02

## [0.5.2] - 2026-09-30

## [0.5.1] - 2026-09-29

## [0.5.0] - 2026-09-28

## [0.4.0] - 2026-09-12

## [0.3.0] - 2026-09-04

## [0.2.1] - 2026-09-03

## [0.2.0] - 2026-09-03

## [0.1.2] - 2026-09-01

## [0.1.1] - 2026-09-01

## [0.1.0] - 2026-08-25

### Added

- First public release of `baukit-runtime`.
