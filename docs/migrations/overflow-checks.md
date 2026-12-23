# Overflow checks and visible panics

Release builds stop on an integer overflow, as tests already do. Each panic gets one log line and one
count, both with the source line and neither with the panic text.

## Turn the checks on

1. Add the setting to `backend/Cargo.toml` and, if you have it, `backend/fuzz/Cargo.toml`:

   ```toml
   [profile.release]
   overflow-checks = true
   ```

   It covers dependencies too. Any other Cargo workspace in the repository needs it as well.
2. Add `overflow` after `protocols` to the `baukit check` lists in `.github/workflows/ci.yml` and
   `CLAUDE.md`. Strict products copy `scripts/quality-gate.sh` and `docs/quality-gate.md`.
3. Run `baukit check overflow --root .`. The [CLI guide](../guide/cli.md#overflow) lists what it finds and
   how to write a waiver.
4. Search your code for arithmetic that is meant to wrap, such as hashes and ring indices, and write
   `wrapping_add` there. Use `checked_*` for values that come from a request. A test finds these places
   only when it reaches the limit.

A handler that overflows answers 500 and the next request is served. A job that overflows fails its
attempt.

## Panics in logs and metrics

`TelemetryBuilder::init` installs a panic hook. You change nothing to get it.

- The log line is `panicked` with target `baukit::panic`, `code.filepath` and `code.lineno`.
- `panics_total` counts by `file` and `line`. The alert `BaukitPanic` reads
  `baukit:panics:increase15m`, so load the recording rules together with the alerts.
- Outside local, standard error no longer has the text of a panic, because it can hold user data. A hook
  that your process installed before `init` still runs. A hook installed after `init` replaces Baukit's
  hook unless it calls the one from `std::panic::take_hook`.
- `supervised task panicked` and the other task errors of `baukit-runtime` no longer have the text either.
  Alerts and log queries that match it need the source line instead.

## Loops that survive a panic

The enqueue listener of `baukit-jobs` and `run_hourly_cleanup` of `baukit-suite` go on after a panic.
`JobError::deferred` with a delay past the last timestamp fails the attempt instead of panicking. For a loop
of your own, use `baukit_runtime::catch_panic` or start it on the `TaskSupervisor`.

Copy these two changes from a fresh render:

- Products with auth: `supervise_erasure` in the API's `src/bin/api.rs` starts the erasure runner on the
  `TaskSupervisor`. Before, a panic there ended erasure while the API stayed ready. Now it stops the
  process. Remove the old `erasure_task`. With browser sessions, copy `end_background_work` with its test from
  `src/browser_session.rs` too. It no longer takes the erasure task, because the supervisor waits for it.
- Products with the platform and without auth: `spawn_erasure_reports` in `src/platform.rs` takes
  `&mut TaskSupervisor` and `&ShutdownToken`, and returns `Result<(), _>`. It starts the reporter again up to
  three times. Remove the old handle and its wait from `api.rs`.
