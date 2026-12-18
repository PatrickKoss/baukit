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
- Python 3.11.4 or newer, git and the tools of the step. `rust-tests` needs cargo-nextest and Docker,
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

A step over its memory limit fails, so start high and lower the limit after you watched the step in
`systemd-cgtop` on the host. `sh scripts/quality-gate.sh --plan` prints the steps that may leave and
contacts no host.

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
   with 5 jobs. If you changed the evidence of the `rust-tests` entry in your `scripts/test-inventory.toml`,
   name `cargo nextest run` there in place of `cargo llvm-cov nextest`.
