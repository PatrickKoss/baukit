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
  `playwright` needs the browsers and their system packages.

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

A step over its memory limit fails, so start high and lower the limit after you watched the step in
`systemd-cgtop` on the host. `sh scripts/quality-gate.sh --plan` prints the steps that may leave and
contacts no host.

A step that needs a secret can't leave. Neither can Android builds, emulators, `images`, the installs and
the web build. A step of your own in `scripts/quality-gate.local.sh` can be split when it runs only the
shard that `BAUKIT_GATE_SHARD` names and writes `count shard RAN of TOTAL tests`.
