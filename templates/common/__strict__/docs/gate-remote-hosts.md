# Gate steps on another host

A heavy step can run on another host over SSH while this one is busy. It is off until `baukit.toml` names the step and a file on your machine lists the hosts:

```toml
[gate.remote.playwright]
memory-gib = 10
shards = 2
prepare = ["web-install", "web-build"]
environment = ["E2E_WEB_PORT"]
```

`memory-gib` is the memory limit of the step on the other host. `shards` splits the step over up to that many hosts, and the step fails unless the tests of all shards add up to the full list. Of the template's steps only `playwright` can be split. `prepare` lists the steps that run there first; without it all steps run that this one starts after. The checkout on the host keeps ignored files such as `web/dist` between runs, so the gate refuses a list without an install or build step of the template that this one starts after. When a step of your own in `scripts/quality-gate.local.sh` leaves files for this one, name it too, because the gate does not know it. `environment` names the variables that go along. The gate refuses names that look like secrets or point at Docker, so a step that needs a secret always runs here. When another `BAUKIT_*` variable is set that the host would not get, the step stays here and the gate names the variable. Android builds and emulators, the `images` step and the steps whose files later steps read can't leave.

The hosts are in `~/.config/baukit/gate-hosts.toml`, or in the file `BAUKIT_GATE_HOSTS` names. The gate refuses a file inside the repository.

```toml
[[host]]
name = "builder"
ssh = "builder"
path = ["~/.local/share/mise/shims", "~/.cargo/bin"]
environment = { DOCKER_HOST = "unix:///run/user/1000/docker.sock" }
```

`ssh` is the destination, with user, port and key in your SSH config. `path` goes in front of the host's `PATH`, because a shell without a terminal often lacks the tool directories. `environment` holds paths and addresses of that host. The gate refuses `BAUKIT_*` names there, because they change what a step checks and the result cache would not know. Name them in `[gate.remote.STEP]` and set them on your machine. `slots` lists folders, such as `["/tmp/heavy-slots/slot-1", "/tmp/heavy-slots/slot-2"]`, for a host where each program creates one with `mkdir` before a heavy run and deletes it afterwards. The step takes the first free one and writes its name and the time into the file `owner` there. The gate run keeps the slot from its first step on that host until it ends, so no other program takes the host between two of its steps, and gives it back also after a failure or an interrupt. A host program that loses the gate gives the slot back at once. A slot of a gate run that died between two steps goes to the next gate after two hours without a step. A step runs on your machine when all slots are taken, and the gate never deletes the slot of another program. The gate always takes `host.lock` in its folder there, so one step runs at a time, whatever the host files of your machines say. `lock` names a second lock file that other programs on that host take too, and `directory` moves the kept checkouts out of `~/.cache/baukit/gate-remote`. The host needs systemd with a user session, Python 3.11.4, git and the tools of the step. Connect once by hand first: the gate accepts only host keys it knows and never asks for a password.

`slice = "compute.slice"` names the slice of the user manager that the step runs in. The default is `agents.slice`. Choose another one when that slice holds your own sessions, so a step does not share their limits. To give the slice limits, write `~/.config/systemd/user/compute.slice` on the host and run `systemctl --user daemon-reload`. Without a unit file systemd creates the slice at the first step, without limits. A dash nests slices: `big-compute.slice` lies in `big.slice`. `reserve-gib` is the free memory that must remain on the host beside the `memory-gib` of the step. The default is 0.

`playwright` starts Chromium and WebKit on the host itself, as the step does here, and does not install them. Run `corepack pnpm exec playwright install --with-deps chromium webkit` there in the `web/` of a checkout, and again when the Playwright version changes. It puts them in `~/.cache/ms-playwright`. `--with-deps` installs the system libraries with `apt-get`, and Playwright builds WebKit on Linux for Ubuntu and Debian only. On another distribution it downloads an Ubuntu build, and WebKit does not start when the host lacks the libraries of that Ubuntu version. The gate has no container for the step, so don't list such a host for a product that names `playwright` in `[gate.remote]`: every step may go to every host in the file. The host also needs unprivileged user namespaces and the veth module for `scripts/with-loopback-network.sh`, and Docker when the product has `web/e2e/screenshots`.

At the start the gate pushes the commit to each host, into a ref below `refs/baukit-gate/`, and asks for its tool versions. It names a host that does not answer and goes on without it. A step then leaves only when the admission sample says this host is over its limits. It draws no cores, locks or memory here, and the Android steps do not wait for it. When no host is free, the step runs here like any other.

A host also refuses a step when it has less free memory than `memory-gib` and `reserve-gib` together, or less free disk than `[quality.disk]` asks for. It checks the filesystem of the kept checkouts and Docker's data root. `BAUKIT_GATE_DISK_FLOOR_GB` changes the floor of your machine only. Below the floor the host first removes kept checkouts that no gate used for a day, the one unused for the longest time first, and nothing else. The lane log gives the reason for each refusal.

On the host the step runs in a systemd scope in the host's `slice` with the memory limit, and its output appears in the lane log. Containers the step starts run outside that scope and its limit. When you stop the gate, when it crashes or when the connection breaks, the host stops the scope and removes the containers the step left. Each Docker call for that has 30 seconds. When the cleanup fails, the lane log says so and the next step on that host tries again. A host whose Docker daemon does not answer takes no step. A broken connection and a step killed for its memory fail the step. They never skip it. Reports and screenshots of a failed step stay on the host in `<directory>/<repository>/checkout` until the next run there.

A pass on another host counts in the result cache with the tool versions of that host, and a hit reads `cached (passed at <sha> on builder, <age>)`. Hosts with different versions that share a step leave no pass. The gate runs everything here when the tree has uncommitted files, when baukit is a path dependency, and with `BAUKIT_GATE_REMOTE=off`.
