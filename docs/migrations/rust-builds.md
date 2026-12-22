# Smaller Rust builds and one way to run cargo

New products build Rust with the pinned version in every shell, link one integration test program per
crate, and keep no debug info in tests. The strict gate can use a compiler cache. Only the Rust version
has to change with the upgrade. Take the rest one by one.

For a generated backend with worker, MCP and OIDC, the target directory of `cargo test --no-run` went
from 15.0 GB with Cargo's default profiles to 5.9 GB with one test program, and to 1.8 GB with the
profiles below. After an edit in the domain crate, the rebuild took about a third of the CPU time.

## Move to Rust 1.100.1

Set `rust = { version = "1.100.1", ... }` in `mise.toml` and run `mise install`.
`baukit generate dockerfile` writes the new builder image into `backend/Dockerfile`. The template's workflows
have the new version too. Change `toolchain` in workflows of your own.

## Run cargo through `scripts/rust-builder.sh`

`make/baukit.mk` and `scripts/openapi.sh` of the template already use `scripts/rust-builder.sh`. In your own
`Makefile`, replace `cargo` with `$(CARGO)` and add `python3 scripts/rust-builder.test.py` to `test-scripts`.

In a shell without mise, `make test` now prints the pinned version and builds with it. Before, it built
with whatever `cargo` was first on `PATH`.

## Set the profiles

Add this to `backend/Cargo.toml`:

```toml
[profile.dev]
debug = "line-tables-only"

[profile.dev.package."*"]
debug = false

[profile.test]
debug = false

[profile.debugger]
inherits = "dev"
debug = "full"

[profile.debugger.package."*"]
debug = "full"
```

Cargo builds every crate again once. Run `rm -rf backend/target` first, or the old files stay beside the
new ones.

A failing test still prints its file and line. The frames of a backtrace lose theirs in tests.
`cargo test --profile debugger` brings them back.

## Link one test program

`baukit check` prints a `test-programs` note for a crate with more than ten integration test programs.
It fails on a file under `tests/` that no `mod` line names, so a file you forget in step 1 is reported.
To merge them:

1. Create `backend/tests/main.rs` with a `mod` line for each file in `backend/tests`, and one for
   `support`. Create `backend/tests/support/mod.rs` with a `pub mod` line for each helper.
2. Replace the `[[test]]` entries of the `-bin` crate with one, `name = "integration"` and
   `path = "../../tests/main.rs"`.
3. Remove every `#[path = "support/..."] mod ...;` from the test files, and import the helpers from
   `crate::support`. Rename `tests/composed/main.rs` to `tests/composed/mod.rs`.
4. Copy `tests/support/telemetry.rs` and use its `prometheus_handle()` in every test that started its own
   `TelemetryBuilder`. The second start in one process fails. A test that installs a `TraceCapture`
   takes `CAPTURE_LOCK` first.
5. A test that starts its own executable again needs the new path of its name, such as
   `config_loader::parses_json_array_environment_values`. With the old name that process runs no test
   and passes. The template now also asserts that one test ran.
6. Rename the insta snapshots from `<file>__*.snap` to `integration__<file>__*.snap`.
7. In `backend/.config/nextest.toml`, replace `binary(conformance)` with `test(/^conformance::/)`. Use
   the same filter instead of `--test conformance` in your scripts, or `--test integration conformance`.

Then compare the number of tests that `cargo nextest list --run-ignored all` prints before and after.

## Use a compiler cache in the gate

```toml
[gate]
compiler-cache = true
```

The strict gate then builds Rust through kache when it is installed, with `CARGO_INCREMENTAL=0`. Use kache 1.1.0
or newer, because older versions can return the output of another build. Run `rm -rf backend/target` once when
you turn the cache on or off. A `RUSTC_WRAPPER` in the environment wins over the setting, also an empty one, so
remove it from the scripts that start your gate.

Run the gate once a night with `sh scripts/quality-gate.sh --no-compiler-cache`. A pass with the cache
does not count for that run, because the wrapper and its version are part of the result key.

## Test threads and waiting steps

`rust-tests` runs 8 tests at once, also when the step gets fewer cores. `[gate] nextest-threads` changes
the number.

Steps that waited for the host as long as `max_wait_seconds` start one by one, with `settle_seconds` between
them. Before, they all started in the same second.
