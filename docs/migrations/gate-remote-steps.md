# Gate steps on another host

The strict gate can run heavy steps on another host over SSH while yours is busy. It stays off until you
set it up, so nothing changes with the upgrade alone.

## Copy the gate

Copy `scripts/gate*.py` with their tests, `scripts/quality-gate.sh`, `docs/quality-gate.md` and
`docs/gate-remote-hosts.md`, and link the last one from `docs/README.md`. The new scripts are
`scripts/gate_remote.py`, `scripts/gate_remote_host.py` and `scripts/gate_remote.test.py`.

The result cache names its folder after the host and path of the origin URL, so SSH and HTTPS clones of a
product share it. The first gate after the upgrade finds an empty folder and runs every step. You can
delete the old folders below `~/.cache/baukit/gate-results/`.

## Prepare the host

The host needs:

- an SSH login with a key, and its host key in your `known_hosts`. Connect once by hand.
- systemd 253 or newer with a user session that runs without a login: `loginctl enable-linger`.
- Python 3.11.4 or newer, git and the tools of the step. The gate brings the Python packages its steps
  import, such as PyYAML, so the host needs none. `rust-tests` needs cargo-nextest and Docker,
  `playwright` needs the browsers and their system packages, which Playwright installs on Ubuntu and Debian
  only, or `playwright-image = true` for the host and Docker, which runs the browsers in the pinned
  Playwright image. `playwright-image` is valid only in the hosts file; the gate refuses it in
  `[gate.remote.STEP]`. `docs/gate-remote-hosts.md` in your product has the details.
- its own rootless Docker daemon with `"cgroup-parent"` set to the host's slice, when the step's containers
  should count against that slice. Containers of a shared or rootful daemon run outside every limit of the
  gate. `memory-gib` limits the step's processes and the container of `web/scripts/playwright-image.sh`,
  which reads it from `BAUKIT_GATE_MEMORY_BYTES`, but no other container the step's tests start.

## Turn it on

Name the steps in `baukit.toml`:

```toml
[gate.remote.rust-tests]
memory-gib = 16
prepare = []

[gate.remote.playwright]
memory-gib = 10
shards = 2
prepare = ["web-install", "web-build"]
```

List the hosts in `~/.config/baukit/gate-hosts.toml`, never in the repository:

```toml
[[host]]
name = "builder"
ssh = "builder"
path = ["~/.local/share/mise/shims", "~/.cargo/bin"]
environment = { DOCKER_HOST = "unix:///run/user/1000/docker.sock" }
```

`workers = N` in `[gate.remote.STEP]` caps the workers of that step on a host. Without it the host's cores
and `memory-gib` set them.

A step whose tests go over its memory limit fails, so start high and lower the limit after you watched the step in
`systemd-cgtop` on the host. `sh scripts/quality-gate.sh --plan` prints the steps that may leave and
contacts no host.

A step goes back to the host that ran it last while that host is free.

A step that needs a secret can't leave. Neither can Android builds, emulators, `images`, the installs and
the web build. A step of your own in `scripts/quality-gate.local.sh` can be split when it runs only the
shard that `BAUKIT_GATE_SHARD` names and writes `count shard RAN of TOTAL tests`.

## Upgrade from 0.46.0

Do nothing when you have no `[gate.remote]` table. Otherwise copy `scripts/gate*.py` and
`docs/gate-remote-hosts.md`, and then:

1. Upgrade every machine and branch that uses the same host. The gate of 0.46.0 skips `host.lock` when its
   host file sets `lock`, so it can still use the checkout while a newer gate does.
2. Add the steps the gate names to `prepare`. It refuses a list without an install or build step that the
   step starts after. For `webkit-repeats` that is `["web-install", "web-build"]`.
3. Move `BAUKIT_*` variables from `environment` in the host file to `environment` of `[gate.remote.STEP]`, and
   set them on your machine.
4. Check the free disk space of each host. It takes no step below the floor of `[quality.disk]`, 40 GB by
   default.
5. Set `slots` in the host file when programs on that host create a folder before a heavy run.
6. Set `slice` when `agents.slice` on that host holds your own sessions, and `reserve-gib` to keep memory free
   beside the step. Both are optional.

## Upgrade from 0.47.1

Copy `scripts/gate*.py` with their tests, and then:

1. Name variables such as `BAUKIT_KEYCLOAK_URL` or `OIDC_AUTHORITY` in `environment` of
   `[gate.remote.STEP]` if the step needs them. The gate counts `KEY`, `KEYS`, `AUTH`, `OAUTH` and
   `AUTHORIZATION` as a secret only as a whole word between underscores, so it no longer refuses them.
2. Copy `docs/gate-remote-hosts.md`. A gate run now keeps the slot it takes on a host from its first step
   there until the run ends, also when other steps run on your machine in between. A run that dies between
   two steps leaves the slot for two hours. Delete the folder by hand if you need the host sooner.
3. Build once on your machine when the product has a private `git` dependency in Cargo, so that
   `$CARGO_HOME/git/db` holds the commit that `Cargo.lock` locks. The gate pushes it from there to the
   host, which then needs no credentials for it.
4. Copy `scripts/quality-gate.sh` and `scripts/test-inventory.toml`. `rust-tests` builds its test binaries
   before it starts PostgreSQL, and on a host each cargo job gets 1.5 GiB of `memory-gib`, so 8 GiB build
   with 5 jobs. When the kernel stops the build for its memory, the host runs the step again with half the
   jobs, see "Memory of a build" in `docs/gate-remote-hosts.md`. If you changed the evidence of the `rust-tests` entry in your `scripts/test-inventory.toml`,
   name `cargo nextest run` there in place of `cargo llvm-cov nextest`.

## Preferring remote workstations and warm caches

Copy `scripts/gate*.py` with their tests, `scripts/mutants.py` with `scripts/mutants.test.py`, and
`docs/gate-remote-hosts.md`.

### Offload first with `BAUKIT_GATE_REMOTE=prefer`

By default (`BAUKIT_GATE_REMOTE=auto` or unset), steps in `[gate.remote.*]` leave only when local admission
reports that your machine is busy. Set `BAUKIT_GATE_REMOTE=prefer` in your shell environment (never in
`baukit.toml`) to send every step listed in `[gate.remote.*]` to a free workstation first, even when your
machine is idle or `BAUKIT_GATE_ADMISSION=off`. If no workstation takes the step, the gate falls back to
running it locally. `BAUKIT_GATE_REMOTE=off` still turns remote execution off, and any unknown value fails
the gate with exit 2.

```bash
BAUKIT_GATE_REMOTE=prefer sh scripts/quality-gate.sh --plan
```

### Warm per-product and shared caches on workstations

Each workstation now keeps caches outside `<directory>/<repository>/checkout` so `git clean -ffd` between
runs does not erase compiled artifacts:

- `<directory>/<repository>/caches/mutants-target` is exported as `BAUKIT_MUTANTS_TARGET_DIR` so `mutants`
  reuses its compiled Cargo artifacts across remote runs without two products sharing a target directory. A
  `.stamp` file tracks `rustc -vV` and the SHA-256 of every tracked `Cargo.lock`; when either changes, the
  host clears and recreates `mutants-target`.
- `<directory>/shared-caches/` supplies default `SCCACHE_DIR` (`SCCACHE_CACHE_SIZE=10G`), `CCACHE_DIR`
  (`CCACHE_MAXSIZE=5G`) and `BAUKIT_QA_GRADLE_BUILD_CACHE` directories when the host environment and
  `gate-hosts.toml` do not already set them.
- Disk pruning stays bounded: shared caches above their size cap (`sccache` 10 GB, `ccache` 5 GB,
  `gradle-build-cache` 5 GB) are removed before disk-floor checks, and when disk drops below `[quality.disk]`
  `floor_gb`, the host removes unused checkouts older than a day, then other products' `caches/` folders,
  then `shared-caches/` largest first, while keeping the active repository's checkout and caches.

### Temporary files on disk

Each step on a host now gets `TMPDIR=<directory>/tmp`, on the disk of the kept checkouts. Before, a step wrote
to `/tmp`, which is in memory on many hosts and counts against `memory-gib`, so a build could be killed for
its temporary files. The host empties the folder before the first `prepare` step and after the step.

1. Copy `scripts/gate_remote_host.py`, `scripts/gate_remote.test.py` and `docs/gate-remote-hosts.md`.
2. If `environment` in `gate-hosts.toml` sets `TMPDIR` only to get off `/tmp`, remove it. A `TMPDIR` there
   still wins, and the gate never empties that folder.
3. If you set `directory`, keep it short. A Unix socket path ends at 107 bytes, and tests create sockets in
   `TMPDIR`.
4. Search your own steps for a fixed `/tmp`. Java ignores `TMPDIR` too. Its option is `-Djava.io.tmpdir`.

To check, run a step on a host and look at `<directory>/tmp` there. It is empty after the step. A line
`delete ... on this host by hand` in the lane log names files that a container left as another user.

### Workstation parity setup

Run this setup once on each workstation so builds stay fast and remote passes match your desktop's result
cache keys:

1. Install matching tool versions via `mise` and `rustup` (stable, MSRV and nightly Rust, `cargo-nextest`,
   `cargo-mutants`, Node, corepack and Docker) and list `~/.local/share/mise/shims` and `~/.cargo/bin` in
   `path` inside `~/.config/baukit/gate-hosts.toml`.
2. Install `sccache`, `ccache` and `mold` (or `lld`). Install `sccache` on both desktop and workstation so
   the `rustc-wrapper` probe matches in `gate_results.py`.
3. Install Playwright browsers and OS packages once on Ubuntu or Debian (`corepack pnpm exec playwright
   install-deps chromium webkit`), or set `playwright-image = true` in `gate-hosts.toml` when Docker runs
   the browser container.

### Recommended `[gate.remote.*]` entries for downstream products

Keep Android emulators, `images`, installs, `web-build` and steps that need secrets local. A typical
product configuration in `baukit.toml` offloads the heavy CPU, Docker and browser steps:

```toml
[gate.remote.rust-clippy]
memory-gib = 10
prepare = []

[gate.remote.rust-msrv]
memory-gib = 10
prepare = []

[gate.remote.rust-tests]
memory-gib = 14
prepare = []

[gate.remote.playwright]
memory-gib = 10
shards = 2
workers = 4
prepare = ["web-install", "web-build"]

[gate.remote.full-stack-e2e]
memory-gib = 12
workers = 4
prepare = ["web-install", "web-build"]

[gate.remote.fuzz]
memory-gib = 12
prepare = []

[gate.remote.mutants]
memory-gib = 12
prepare = []
```

Trim any table whose step does not exist in your product (for example, omit `playwright` and
`full-stack-e2e` in backend-only products), then run `sh scripts/quality-gate.sh --plan` to verify the
settings.
