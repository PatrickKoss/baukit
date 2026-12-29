# Gates that share a host

Three environment variables let several gates run on one machine at the same time: `BAUKIT_GATE_LOCK_DIR`, `BAUKIT_HEAVY_SLOT_DIR` and `BAUKIT_GATE_CORE_POOL`. Without them a gate counts only its own steps, and CI leaves them unset. [Quality gate](quality-gate.md) describes the lanes and steps.

## Locks

`BAUKIT_GATE_LOCK_DIR` names a directory with one `<resource>.lock` file per host resource. A step that needs resources queues a ticket in `$BAUKIT_GATE_LOCK_DIR/queue` that names each one and whether it wants it exclusively, shared or as a creator. It then takes all its `flock` files in one non-blocking pass, `android` first, `docker-network` next and any other resource after those by name, and releases them when the step ends. It starts the pass only when no earlier live ticket conflicts with it, and two tickets conflict when they name one resource and do not both want it shared or both as creators. A later step therefore cannot overtake an earlier one, which bounds every wait by the holders ahead. A step that needs two locks cannot starve behind single-lock steps that keep arriving, and an exclusive, shared or creator step cannot starve behind a stream of steps from another mode, because `flock` alone grants in no particular order. The kernel drops a dead gate's ticket and locks. Waiters poll every 50 ms.

Chromium reports `ERR_NETWORK_CHANGED` when `docker network create` or `docker network rm` runs on the host. Starting and stopping containers does not trigger it. A browser inside a container, such as a Playwright `run-server` container that a host client drives, does not see these changes. The `docker-network` resource covers this. `android-e2e` takes it as a creator because `services.sh` starts the QA backend with `docker compose up`, and compose creates a project network, and the browsers it drives run inside the emulators, not on the host network. `android-boot`, `android-e2e` and `android-debug` take `android`, which covers boot, install and Maestro on every emulator of the host. Steps that run through `scripts/with-loopback-network.sh`, which wraps `playwright` and `webkit-repeats`, take no lock because the namespace isolates them from host network changes. A product step that drives a browser on the host network and does not use that wrapper declares `docker-network` under `[quality.shared_resources]`, so such steps run together and wait for creators and exclusive holders. A step that creates or removes Docker networks, such as compose with its own network or Testcontainers `with_network`, and drives no browser on the host network declares it under `[quality.creator_resources]`, so creators run together and wait for shared and exclusive holders. A step that does both declares it under `[quality.resources]`. `full-stack-e2e` takes it exclusively by default, because a stack script usually does both. A step named in more than one of the three tables for one resource takes it exclusively.

```toml
[quality.resources]
android = ["emulator-smoke"]
docker-network = ["compose-and-host-browser"]

[quality.creator_resources]
docker-network = ["compose-e2e"]

[quality.shared_resources]
docker-network = ["host-browser-e2e"]
```

With a lock directory set, steps that hold a resource start only after the `fast` lane has passed. When it failed they print `not run (fast lane failed)` and never queue for a lock. A `fast` step therefore cannot run after such a step, directly or through other steps. The gate then exits with status 2 before it runs anything and names both steps. A step waits for its locks before it draws cores, so a queued step holds none.

## Slots for heavy steps

`BAUKIT_HEAVY_SLOT_DIR` names a machine-wide directory of counted resources. A counted resource admits `capacity` holders at once through `<resource>.slot-<n>.lock` files, and a heavy step leases one slot of each counted resource it maps to with a non-blocking `flock`, polling every 500 ms, before it takes its locks and cores. It holds the slot only while it runs, and the kernel frees the slot of a gate that dies. `emulator-browser` covers `android-boot`, `android-e2e`, `playwright` and `webkit-repeats`; `docker-heavy` covers `rust-tests` and `full-stack-e2e`. Both have capacity 2, and `BAUKIT_GATE_RESOURCE_CAPACITY="docker-heavy=1 emulator-browser=3"` changes it for every gate on the host. `[quality.resources]` adds steps or lanes to either one, for example `docker-heavy = ["integration"]`. A step `--affected` does not plan takes no slot. Steps named together under `[quality.slot_groups]`, for example `browser-stack = ["full-stack-e2e", "integration"]`, share one slot of each resource they lease: the first one takes it, the others join it, and the last one to end frees it. Use it for steps that are parts of one suite and belong side by side. A step is in one group at most. The step's environment gets `BAUKIT_HEAVY_SLOT_HELD` with the slots it holds, and the gate does not lease a resource again when `BAUKIT_HEAVY_SLOT_HELD` already names one of its slots, so a wrapper that holds a slot does not deadlock at capacity 1. A step takes the slots of all its resources together or none. When the same holders keep them for `BAUKIT_GATE_SLOT_WAIT_SECONDS` (7200), the step fails and names each holder with its directory and pid. That also ends the wait of two wrappers that each hold the resource the other's gate needs. `python3 scripts/gate_locks.py lease docker-heavy -- COMMAND` runs a command outside the gate under a slot. Without `BAUKIT_HEAVY_SLOT_DIR` there are no leases. `--plan` prints a `leases:` line per step.

## Admission by host pressure

Counted leases and the core pool only count the gate's own work. Before a heavy step leases a counted resource or draws cores, the gate also takes fresh samples of the host from `/proc` until all of these sit inside the limits of `[quality.admission]`: the 1-minute load per usable core, the runnable count from `/proc/loadavg` per core, `MemAvailable` as a percentage of `MemTotal`, and PSI `some avg10` for cpu, memory and io where `/proc/pressure` exists. WSL has no `/proc/pressure`, so PSI is skipped there. Light steps and cached steps skip admission. The lease capacity stays the hard cap: admission only delays a step, it never lets one past a full lease.

A step starts only when every value is inside its limit tightened by `band`: below `limit * (1 - band)` for the maximums and above `limit * (1 + band)` for the memory floor. The admission then writes the wall time into `admission.stamp` under an `flock`, in `BAUKIT_HEAVY_SLOT_DIR`, else `BAUKIT_GATE_LOCK_DIR`, else the gate's log directory. Any other admission within `settle_seconds` of that stamp, in this gate or another one, waits out the rest of the window plus a random jitter of up to `jitter_seconds` and then samples again. Two gates that read the same good sample therefore start one step, not two, and the second sees the load the first one added. A quiet host, with every value inside half of its admission limit, skips the settle window, so the lanes of one gate on an idle machine still start together. While the host is over a limit, the step prints `waits for the host` with the values over their limit once and samples every `poll_seconds` plus jitter. After `max_wait_seconds` it starts anyway, so a starved host slows the gate but never hangs it. It still waits out the settle window of the step that started before it. Steps that reach the maximum wait together therefore start one by one, and each one prints `starts after ... s, past the maximum admission wait, although the host is over its limits`.

The summary lists the queue time of every step that waited, apart from its run time. Queue time runs from the moment a step is ready until its command starts, so it covers admission, leases, locks and cores.

```toml
[quality.admission]
enabled = true
max_load_per_core = 1.5
max_runnable_per_core = 2.0
min_mem_available_percent = 15
max_psi_some_avg10 = 40
band = 0.2
settle_seconds = 30
jitter_seconds = 10
poll_seconds = 5
max_wait_seconds = 600
```

These are the defaults, and every key is optional. `enabled = false` turns admission off, and so does `BAUKIT_GATE_ADMISSION=off` for one run. The gate exits with status 2, and `baukit doctor` fails, on an unknown key, a negative number, a `band` of 1 or more or a `poll_seconds` of 0.

### A step that needs a quiet host

A step whose result depends on the load of the host, such as a check of CPU time per row, can ask for a lower load than the other steps:

```toml
[quality.admission.quiet_steps]
query-cost = 0.5
```

The value replaces `max_load_per_core` for that step, with the same `band`: with 0.5 it starts below 0.4 per core. The other limits stay. Only this step waits, and the steps after it in its lane. Other lanes start their steps at the general limit, so put the step in a lane of its own, or late, when its lane has other work. After `max_wait_seconds` it starts on a loaded host like any other step and prints `starts after ... s, past the maximum admission wait`, so a check that measures must still tell a loaded host from a slow program. The limit holds for the start: steps that start later can raise the load while it runs. `admission_wait_s` in `timings.json` holds the seconds it waited, and `--plan` prints its limit. A step that runs on another host does not wait for this one. The gate exits with status 2, and `baukit doctor` fails, on an unknown step name, a light step, which skips admission, and a value that is not above 0 and below `max_load_per_core`.

### Where the defaults come from

The defaults come from a 24-core WSL host with 46 GiB of RAM and no PSI. Idle, it sat at load 2.1 (0.09 per core), 1 runnable and 52% `MemAvailable`. During `--step cli-tests` the load stayed between 2.4 and 7.3 (at most 0.31 per core), the runnable count peaked at 30 (1.25 per core) and `MemAvailable` stayed near 50%. Passing full gates run at a load near the core count, about 1.0 per core. Starved runs, with doubled Maestro key input, an emulator boot ANR and missed wall-time limits, ran at load 30 to 100, 1.25 to 4 per core, and six parallel product gates drove the load into the thousands and rebooted WSL. With a load limit of 1.5 and a band of 0.2, a step starts below 1.2 per core: above a passing gate's own load, below the point where starved runs began. The runnable count jumps from one sample to the next, so its limit of 2.0 (start below 1.6 per core) sits above the 1.25 peak of a medium step and only holds a step back on a host that is already saturated. The 15% memory floor (start above 18%, 8.4 GiB here) leaves room for an emulator or a Playwright run. The PSI limit of 40, start below 32, is a guess and not a measurement, because this host has no PSI: at `some avg10` 32, tasks wait on the resource a third of the time. The settle window of 30 s covers half of the 1-minute load average's reaction to a new step. The 600 s maximum wait matches `BAUKIT_QA_ANDROID_LOAD_WAIT_SECONDS`. Scale the per-core limits down on a host with slow cores or little RAM per core.

## Shared cores

`BAUKIT_GATE_CORE_POOL` names a directory of `slot-<n>.lock` files, one per core. The gate with the most `BAUKIT_GATE_CORES` sets how many there are. A gate with fewer cores may take any free slot, and never holds more than its own `BAUKIT_GATE_CORES`. Slot files stay after a gate ends, so to make the pool smaller, delete the directory while no gate runs. Every step draws its cores by taking slots with a non-blocking `flock`, so gates on one host never run more cores than the pool has. Each gate registers in `$BAUKIT_GATE_CORE_POOL/gates`, and the share of a step is computed from the pool size divided by the number of live gates, at most `BAUKIT_GATE_CORES`, so two gates at once start with half the pool each instead of the first one taking all of it. A step that finds too few slots polls every 200 ms. The cores a gate holds back for its emulator steps and for steps with `min_cores` count in the pool too: its other steps leave that many slots free. Another gate may still take them. The kernel frees the slots when a step ends or the gate dies. Step lines report `waited N s for android.lock` and `N of M pool cores free`.

The gate opens lock and slot files with close-on-exec and starts steps with `close_fds`, so emulators, backends and previews that outlive a step hold none of them.
