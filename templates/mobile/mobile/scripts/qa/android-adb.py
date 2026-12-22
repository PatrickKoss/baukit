import hashlib
import math
import os
import re
import shutil
import socket
import subprocess
import sys
import time
from collections.abc import Callable
from dataclasses import dataclass
from pathlib import Path

DEFAULT_PROBE_TIMEOUT = 10
DEFAULT_COMMAND_TIMEOUT = 60
ADB_TIMEOUT_SETTING = "BAUKIT_QA_ADB_TIMEOUT_SECONDS"
DEFAULT_BOOT_TIMEOUT = 360
DEFAULT_IDLE_TIMEOUT = 180
DEFAULT_DETACH_GRACE = 30
DEVICE_GONE_STATUS = 1
DEFAULT_SETTLE_TIMEOUT = 600
DEFAULT_STOP_TIMEOUT = 120
DEFAULT_WIFI_TIMEOUT = 90
DEFAULT_KEYBOARD_TIMEOUT = 120
DEFAULT_LOAD_WAIT_TIMEOUT = 600
DEFAULT_MAX_LOAD_PER_CORE = 2.0
LOAD_POLL_INTERVAL = 15
HOST_ALIAS = "10.0.2.2"
LOOPBACK = "127.0.0.1"
FIRST_ADB_CONSOLE_PORT = 5554
LAST_ADB_CONSOLE_PORT = 5584
RELAY_SERVER_PORT_OFFSET = 10000
LAST_PORT = 65535
TCP_LISTEN = "0A"
LOOPBACK_LISTENERS = {
    "00000000",
    "0100007F",
    "00000000000000000000000000000000",
    "0000000000000000FFFF00000100007F",
}
CONSOLE_CONNECT_TIMEOUT = 1.0
SERIAL_PATTERN = re.compile(r"^emulator-(\d+)$")
WIFI_STATUS_LINES = 4
SETTLE_WINDOW_POLLS = 5
QUIET_CORES = 1.0
GUEST_SETTINGS = ("disk.dataPartition.size", "vm.heapSize")
SNAPSHOT_PREFIX = "baukit-clean"
SNAPSHOT_HASH_LENGTH = 12
IDLE_STABLE_PROBES = 3
MIN_EVENT_FIELDS = 3
HEALTH_BASE_ARGUMENTS = 4
BOOT_BASE_ARGUMENTS = 4
POLL_INTERVAL = 2
READY_STATE = "device"
FOREIGN_UNREADY_STATUS = 3
MAESTRO_LISTING = (
    "Maestro reports every Android device as not connected while any adb transport is not ready"
)
SYSTEMUI = "com.android.systemui"
SYSTEMUI_SERVICE = "com.android.systemui/.keyguard.KeyguardService"
SERVICE_DUMP_FAILURES = ("Failure while dumping", "Got a RemoteException", "(not running)")
ACCEPTED_ANR_PROPERTY = "debug.baukit.qa.accepted_anr"
ANR_TIME = "ANR time:"
ANR_DIALOG = "Not Responding"
CLOSE_SYSTEM_DIALOGS = "android.intent.action.CLOSE_SYSTEM_DIALOGS"
SETTINGS_SEARCH = "android.settings.APP_SEARCH_SETTINGS"
CRITICAL_PACKAGES = {
    SYSTEMUI,
    "com.android.inputmethod.latin",
    "com.google.android.inputmethod.latin",
}


@dataclass(frozen=True)
class Timing:
    clock: Callable[[], float] = time.monotonic
    sleep: Callable[[float], None] = time.sleep


SYSTEM_TIMING = Timing()


@dataclass(frozen=True)
class Emulator:
    serial: str
    pid: int | None = None


def run_command(command: list[str], **options) -> subprocess.CompletedProcess:
    return subprocess.run(  # noqa: S603 -- fixed adb program or the caller's argv list, no shell
        command, check=False, stdin=subprocess.DEVNULL, **options
    )


def timeout_setting(name: str, default: int) -> float:
    value = float(os.environ.get(name, default))
    if not math.isfinite(value) or value <= 0:
        raise ValueError(f"{name} must be a positive finite number")
    return value


def process_running(pid: int) -> bool:
    result = run_command(["ps", "-o", "stat=", "-p", str(pid)], capture_output=True, text=True)
    state = result.stdout.strip()
    return result.returncode == 0 and bool(state) and not state.startswith("Z")


def wait_for_boot(
    adb: str, serial: str, probe_timeout: float, boot_timeout: float, pid: int | None = None
) -> int:
    deadline = time.monotonic() + boot_timeout
    while (remaining := deadline - time.monotonic()) > 0:
        exited = pid is not None and not process_running(pid)
        try:
            result = run_command(
                [adb, "-s", serial, "shell", "getprop", "sys.boot_completed"],
                capture_output=True,
                text=True,
                timeout=min(probe_timeout, remaining),
            )
            if result.returncode == 0 and result.stdout.strip() == "1":
                return 0
        except subprocess.TimeoutExpired:
            print("qa: Android boot probe timed out", file=sys.stderr)
        if exited:
            print(f"qa: process {pid} of {serial} exited before {serial} booted", file=sys.stderr)
            return 1
        time.sleep(min(poll_interval(), max(0, deadline - time.monotonic())))
    return 124


def proc_root() -> Path:
    return Path(os.environ.get("BAUKIT_QA_PROC_ROOT") or "/proc")


def listening_ports(proc: Path) -> set[int]:
    ports = set()
    for table in ("tcp", "tcp6"):
        for line in (read_optional(proc / "net" / table) or "").splitlines()[1:]:
            _, local, _, state = line.split()[:4]
            address, port = local.split(":")
            if state == TCP_LISTEN and address in LOOPBACK_LISTENERS:
                ports.add(int(port, 16))
    return ports


def bindable(port: int) -> bool:
    with socket.socket() as probe:
        probe.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        try:
            probe.bind((LOOPBACK, port))
        except OSError:
            return False
    return True


def relay_server_port(adb_port: int) -> int:
    port = adb_port + RELAY_SERVER_PORT_OFFSET
    return port if port <= LAST_PORT else adb_port - RELAY_SERVER_PORT_OFFSET


def emulator_ports(console: int) -> dict[str, int]:
    adb_port = console + 1
    return {"console": console, "adb": adb_port, "adb relay": relay_server_port(adb_port)}


def occupied_ports(ports: set[int]) -> set[int]:
    proc = proc_root()
    if proc.is_dir():
        return listening_ports(proc) & ports
    return {port for port in ports if not bindable(port)}


def free_console_port_mode(_probe_timeout: float) -> int:
    reserved = {int(port) for port in sys.argv[2:]}
    for console in range(LAST_ADB_CONSOLE_PORT, FIRST_ADB_CONSOLE_PORT - 1, -2):
        if console not in reserved and not occupied_ports(set(emulator_ports(console).values())):
            print(console)
            return 0
    print(
        f"qa: no free emulator port pair from {FIRST_ADB_CONSOLE_PORT}"
        f" to {LAST_ADB_CONSOLE_PORT + 1}",
        file=sys.stderr,
    )
    return 1


def require_free_ports_mode(_probe_timeout: float) -> int:
    console, setting = int(sys.argv[2]), sys.argv[3]
    ports = emulator_ports(console)
    occupied = occupied_ports(set(ports.values()))
    for name, port in ports.items():
        if port in occupied:
            print(
                f"qa: another program listens on {LOOPBACK}:{port}, the {name} port of "
                f"emulator-{console}; stop it or set {setting} to a free range",
                file=sys.stderr,
            )
            return 1
    return 0


def shell(adb: str, serial: str, timeout: float, *command: str) -> str | None:
    try:
        result = run_command(
            [adb, "-s", serial, "shell", *command],
            capture_output=True,
            text=True,
            timeout=timeout,
        )
    except subprocess.TimeoutExpired:
        return None
    return result.stdout if result.returncode == 0 else None


@dataclass(frozen=True)
class IdleProbe:
    pid: str = ""
    focus: str = ""
    answers: bool = False

    @property
    def anr_dialog(self) -> bool:
        return ANR_DIALOG in self.focus

    @property
    def idle(self) -> bool:
        focused = bool(self.focus) and "null" not in self.focus
        return bool(self.pid) and focused and not self.anr_dialog and self.answers

    def describe(self) -> str:
        answer = "answers" if self.answers else "does not answer"
        focus = self.focus or "no mCurrentFocus line"
        return f"systemui pid {self.pid or 'none'} {answer}, {focus}"


def systemui_answers(adb: str, serial: str, timeout: float) -> bool:
    """Whether the main thread of the system UI runs what others ask of it.

    Android dumps a service on the main thread of its process and gives up after 5 s. An app that
    does not answer for 20 s gets an ANR, but its process, its window and `sys.boot_completed`
    look the same before.
    """
    dump = shell(adb, serial, timeout, "dumpsys", "activity", "service", SYSTEMUI_SERVICE) or ""
    return f"SERVICE {SYSTEMUI_SERVICE}" in dump and not any(
        failure in dump for failure in SERVICE_DUMP_FAILURES
    )


def systemui_idle_probe(adb: str, serial: str, timeout: float) -> IdleProbe:
    pid = (shell(adb, serial, timeout, "pidof", SYSTEMUI) or "").strip()
    windows = shell(adb, serial, timeout, "dumpsys", "window", "displays") or ""
    focus = next((line.strip() for line in windows.splitlines() if "mCurrentFocus=" in line), "")
    return IdleProbe(pid, focus, systemui_answers(adb, serial, timeout))


def close_anr_dialog(adb: str, serial: str, timeout: float, probe: IdleProbe) -> None:
    """A quick-boot snapshot keeps an ANR dialog that was open when it was saved, and only
    CLOSE_SYSTEM_DIALOGS closes it; hide_error_dialogs and KEYCODE_BACK leave it focused."""
    print(f"qa: closing an ANR dialog on {serial}: {probe.focus}", file=sys.stderr)
    shell(adb, serial, timeout, "am", "broadcast", "-a", CLOSE_SYSTEM_DIALOGS)


def poll_interval() -> float:
    return float(os.environ.get("BAUKIT_QA_POLL_SECONDS", POLL_INTERVAL))


def detach_grace() -> float:
    return float(os.environ.get("BAUKIT_QA_DETACH_GRACE_SECONDS", DEFAULT_DETACH_GRACE))


def transport_error(adb: str, serial: str, timeout: float) -> str:
    """What adb says about a device it cannot reach, empty when it reaches it or does not answer."""
    try:
        result = run_command(
            [adb, "-s", serial, "get-state"], capture_output=True, text=True, timeout=timeout
        )
    except subprocess.TimeoutExpired:
        return ""
    state = result.stdout.strip()
    if result.returncode == 0 and state == "device":
        return ""
    return result.stderr.strip() or f"adb reports it as {state or 'unknown'}"


def wait_for_wifi_route(adb: str, serial: str, probe_timeout: float, wifi_timeout: float) -> int:
    started = time.monotonic()
    deadline = started + wifi_timeout
    route = ""
    while deadline - time.monotonic() > 0:
        route = shell(adb, serial, probe_timeout, "ip", "-4", "route", "get", HOST_ALIAS) or ""
        if " dev wlan0 " in f" {route} ":
            print(
                f"qa: {serial} has a Wi-Fi route after {round(time.monotonic() - started)} s",
                file=sys.stderr,
            )
            return 0
        time.sleep(min(poll_interval(), max(0, deadline - time.monotonic())))
    status = shell(adb, serial, probe_timeout, "cmd", "wifi", "status") or ""
    print(
        f"qa: {serial} has no Wi-Fi route to {HOST_ALIAS}; offline flows need Wi-Fi",
        file=sys.stderr,
    )
    print(f"qa: last route: {route.strip() or 'none'}", file=sys.stderr)
    print(
        f"qa: Wi-Fi status: {wifi_summary(status)}",
        file=sys.stderr,
    )
    return 124


def wait_for_idle(
    adb: str,
    serial: str,
    probe_timeout: float,
    idle_timeout: float,
    *,
    timing: Timing = SYSTEM_TIMING,
) -> int:
    deadline = timing.clock() + idle_timeout
    stable = 0
    last_pid = None
    gone_since = None
    probe = IdleProbe()
    while deadline - timing.clock() > 0:
        probe = systemui_idle_probe(adb, serial, probe_timeout)
        if probe.anr_dialog:
            close_anr_dialog(adb, serial, probe_timeout, probe)
        pid = probe.pid if probe.idle else None
        stable = stable + 1 if pid is not None and pid == last_pid else 0
        last_pid = pid
        if stable >= IDLE_STABLE_PROBES - 1:
            return 0
        error = "" if probe.pid else transport_error(adb, serial, probe_timeout)
        if not error:
            gone_since = None
        elif gone_since is None:
            gone_since = timing.clock()
        if gone_since is not None and timing.clock() - gone_since >= detach_grace():
            print(
                f"qa: {serial} has been gone from adb for {detach_grace():g} s: {error}",
                file=sys.stderr,
            )
            return DEVICE_GONE_STATUS
        timing.sleep(min(poll_interval(), max(0, deadline - timing.clock())))
    print("qa: systemui did not settle before the idle deadline", file=sys.stderr)
    print(f"qa: last idle probe: {probe.describe()}", file=sys.stderr)
    return 124


def dump_field(dump: str, name: str) -> str | None:
    match = re.search(rf"\b{name}=(\S+)", dump)
    return match.group(1) if match else None


def keyboard_state(dump: str) -> tuple[bool, str]:
    """The keyboard's own field decides; the system server sets mInputShown before it draws."""
    for name in ("mIsInputViewShown", "mInputShown"):
        value = dump_field(dump, name)
        if value is not None:
            return value == "true", f"{name}={value}"
    return False, "dumpsys input_method names no keyboard state"


def open_settings_search(adb: str, serial: str, timeout: float) -> str | None:
    """Returns why the search did not open. A start that runs into the timeout may still open it."""
    command = [adb, "-s", serial, "shell", "am", "start", "-a", SETTINGS_SEARCH]
    try:
        result = run_command(command, capture_output=True, text=True, timeout=timeout)
    except subprocess.TimeoutExpired:
        return None
    output = f"{result.stdout}\n{result.stderr}"
    error = next((line.strip() for line in output.splitlines() if line.startswith("Error")), None)
    return error or (f"am start ended with {result.returncode}" if result.returncode else None)


def warm_keyboard(
    adb: str,
    serial: str,
    probe_timeout: float,
    keyboard_timeout: float,
    *,
    timing: Timing = SYSTEM_TIMING,
) -> int:
    """Opens the keyboard once, so its first start does not hit Android's 2.5 s limit per key."""
    started = timing.clock()
    deadline = started + keyboard_timeout
    failure = open_settings_search(adb, serial, probe_timeout)
    if failure is not None:
        print(f"qa: could not open the settings search on {serial}: {failure}", file=sys.stderr)
        return 1
    shown, state = False, "never probed"
    while not shown and (remaining := deadline - timing.clock()) > 0:
        timeout = min(probe_timeout, remaining)
        dump = shell(adb, serial, timeout, "dumpsys", "input_method")
        shown, state = (
            (False, "dumpsys input_method failed") if dump is None else keyboard_state(dump)
        )
        if not shown:
            timing.sleep(min(poll_interval(), max(0, deadline - timing.clock())))
    shell(adb, serial, probe_timeout, "input", "keyevent", "KEYCODE_HOME")
    if not shown:
        print(
            f"qa: the keyboard did not open on {serial} within {keyboard_timeout:g} s ({state});"
            " Maestro's text would arrive with doubled characters",
            file=sys.stderr,
        )
        return 124
    print(
        f"qa: keyboard on {serial} opened after {timing.clock() - started:.0f} s", file=sys.stderr
    )
    return 0


def cpu_counters(stat: str) -> tuple[int, int, int] | None:
    lines = stat.splitlines()
    total_line = next((line.split() for line in lines if line.startswith("cpu ")), None)
    cores = sum(1 for line in lines if re.match(r"cpu\d+ ", line))
    if total_line is None or not cores:
        return None
    values = [int(value) for value in total_line[1:]]
    idle = sum(values[3:5])
    return sum(values), sum(values) - idle, cores


def busy_cores(before: tuple[int, int, int], after: tuple[int, int, int]) -> float:
    total = after[0] - before[0]
    return 0.0 if total <= 0 else (after[1] - before[1]) / total * after[2]


def settle(
    adb: str,
    serial: str,
    probe_timeout: float,
    settle_timeout: float,
    *,
    timing: Timing = SYSTEM_TIMING,
) -> int:
    clock = timing.clock
    start = clock()
    deadline = start + settle_timeout
    shell(
        adb,
        serial,
        max(probe_timeout, deadline - clock()),
        "cmd",
        "package",
        "bg-dexopt-job",
    )
    window = SETTLE_WINDOW_POLLS * poll_interval()
    before = None
    while clock() < deadline:
        stat = shell(adb, serial, probe_timeout, "cat", "/proc/stat")
        after = cpu_counters(stat) if stat else None
        if after is None:
            if attached(adb, serial, probe_timeout):
                print(f"qa: lost {serial} while it settled", file=sys.stderr)
                return 1
        elif before is not None and busy_cores(before, after) < QUIET_CORES:
            print(f"qa: {serial} settled in {clock() - start:.0f} s")
            return 0
        before = after
        timing.sleep(min(window, max(0, deadline - clock())))
    print(f"qa: {serial} did not settle within {settle_timeout:.0f} s; saving the snapshot anyway")
    return 0


def snapshot_name(config: Path, sdk_root: Path, schema: str, *emulator_args: str) -> str:
    """Name the snapshot after everything the saved guest depends on.

    `emulator_args` are the launch arguments that change the guest, such as `-memory 2048`. The
    emulator compares its own list of hardware settings with the saved one, and an update can
    change that list, so its version counts as well.
    """
    settings = {}
    for line in (config.read_text() if config.is_file() else "").splitlines():
        key, separator, value = line.partition("=")
        if separator:
            settings[key.strip()] = value.strip()
    image = settings.get("image.sysdir.1", "").strip("/")
    digest = hashlib.sha256()
    for part in (
        image,
        read_optional(sdk_root / image / "source.properties") or "",
        read_optional(sdk_root / "emulator/source.properties") or "",
        *sorted(
            f"{key}={value}"
            for key, value in settings.items()
            if key.startswith("hw.") or key in GUEST_SETTINGS
        ),
        schema,
        *emulator_args,
    ):
        digest.update(part.encode() + b"\0")
    return f"{SNAPSHOT_PREFIX}-{digest.hexdigest()[:SNAPSHOT_HASH_LENGTH]}"


def save_snapshot(adb: str, serial: str, name: str, timeout: float) -> int:
    """Save a quick-boot snapshot; `adb emu` exits 0 even when the emulator refuses to save."""
    command = [adb, "-s", serial, "emu", "avd", "snapshot", "save", name]
    try:
        result = run_command(command, capture_output=True, text=True, timeout=timeout)
    except subprocess.TimeoutExpired:
        print(f"qa: {serial} did not save snapshot {name} within {timeout:g} s", file=sys.stderr)
        return 124
    reply = result.stdout.split()
    if result.returncode == 0 and reply[-1:] == ["OK"]:
        return 0
    answer = (result.stdout + result.stderr).strip() or "no answer"
    print(f"qa: {serial} did not save snapshot {name}: {answer}", file=sys.stderr)
    return 1


def loaded_snapshots(avd_name: str, proc: Path = Path("/proc")) -> set[str]:
    return {
        pairs["-snapshot"]
        for pairs in process_arguments(proc)
        if pairs.get("-avd") == avd_name and "-snapshot" in pairs
    }


def process_arguments(proc: Path = Path("/proc")) -> list[dict[str, str]]:
    running = []
    for cmdline in proc.glob("[0-9]*/cmdline"):
        try:
            args = cmdline.read_bytes().decode(errors="replace").split("\0")
        except OSError:
            continue
        running.append(dict(zip(args, args[1:], strict=False)))
    return running


def process_avd_home(environ: Path) -> str | None:
    """Where the process keeps its AVDs; None when its environment does not tell."""
    try:
        entries = environ.read_bytes().decode(errors="replace").split("\0")
    except OSError:
        return None
    variables = dict(entry.split("=", 1) for entry in entries if "=" in entry)
    if home := variables.get("ANDROID_AVD_HOME"):
        return home
    moved = variables.keys() & {"ANDROID_EMULATOR_HOME", "ANDROID_SDK_HOME", "ANDROID_USER_HOME"}
    if moved or not variables.get("HOME"):
        return None
    return f"{variables['HOME']}/.android/avd"


def process_uses_avd(process: Path, avd_dir: Path) -> bool:
    try:
        args = (process / "cmdline").read_bytes().decode(errors="replace").split("\0")
    except OSError:
        return False
    if dict(zip(args, args[1:], strict=False)).get("-avd") != avd_dir.name.removesuffix(".avd"):
        return False
    home = process_avd_home(process / "environ")
    return home is None or Path(home) == avd_dir.parent


PROCESS_LOOKS = 3


def avd_running(avd_dir: Path, proc: Path = Path("/proc")) -> bool:
    """Whether an emulator runs this AVD; one whose AVD home is unreadable counts as running.

    A process that starts a program or ends shows an empty environment for a moment, so the
    answer needs several looks.
    """
    return any(
        all(process_uses_avd(cmdline.parent, avd_dir) for _ in range(PROCESS_LOOKS))
        for cmdline in proc.glob("[0-9]*/cmdline")
    )


# The emulator rebuilds the cache partition when version_num.cache is missing.
SEED_SUFFIXES = (".img", ".img.qcow2", "version_num.cache")


def retarget_hardware(hardware: Path, base_avd: str, clone_avd: str) -> None:
    """Point a copied snapshot's hardware.ini at the clone; the emulator refuses a mismatch."""
    if not hardware.is_file():
        return
    clone_name = clone_avd.removesuffix(".avd")
    identity = {"avd.name", "avd.id"}
    lines = [
        f"{key} = {clone_name}"
        if (key := line.partition(" = ")[0]) in identity
        else line.replace(f"/{base_avd}/", f"/{clone_avd}/")
        for line in hardware.read_text().splitlines()
    ]
    hardware.write_text("\n".join(lines) + "\n")


def copy_cow(source: Path, target: Path) -> None:
    result = run_command(
        ["cp", "-a", "--reflink=auto", str(source), str(target)],
        capture_output=True,
        text=True,
    )
    if result.returncode == 0:
        return
    if source.is_dir():
        shutil.copytree(source, target)
    else:
        shutil.copy2(source, target)


def seed_clone(base_dir: Path, clone_dir: Path, snapshot: str, running: bool) -> int:
    """Copy the base AVD's disks and quick-boot snapshot into an extra AVD that has none.

    The qcow2 overlays name their backing files relative to the AVD directory, so the copies
    resolve to the clone's own images. A running base emulator writes its overlays, so the
    copy waits for a stopped base.
    """
    source = base_dir / "snapshots" / snapshot
    if running or not source.is_dir() or not (base_dir / f"{snapshot}.ready").is_file():
        return 1
    target = clone_dir / "snapshots" / snapshot
    shutil.rmtree(target, ignore_errors=True)
    target.parent.mkdir(parents=True, exist_ok=True)
    for image in base_dir.iterdir():
        if image.is_file() and image.name.endswith(SEED_SUFFIXES):
            copy_cow(image, clone_dir / image.name)
    copy_cow(source, target)
    retarget_hardware(target / "hardware.ini", base_dir.name, clone_dir.name)
    (clone_dir / f"{snapshot}.ready").touch()
    prune_snapshots(clone_dir, snapshot, loaded_snapshots(clone_dir.name.removesuffix(".avd")))
    print(f"qa: seeded {clone_dir.name} from the {snapshot} snapshot of {base_dir.name}")
    return 0


def seed_clone_mode(_probe_timeout: float) -> int:
    base_dir, clone_dir, snapshot = Path(sys.argv[2]), Path(sys.argv[3]), sys.argv[4]
    return seed_clone(base_dir, clone_dir, snapshot, avd_running(base_dir))


def prune_snapshots(avd_dir: Path, keep: str, loaded: set[str]) -> int:
    """Delete every other baukit snapshot of this AVD except ones a running emulator loaded."""
    snapshots = avd_dir / "snapshots"
    older = [
        entry
        for entry in (snapshots.iterdir() if snapshots.is_dir() else ())
        if entry.name.startswith(SNAPSHOT_PREFIX) and entry.name != keep and entry.is_dir()
    ]
    kept = {keep, *loaded}
    for entry in older:
        if entry.name in kept:
            print(f"qa: kept older quick-boot snapshot {entry.name} that a running emulator loaded")
            continue
        shutil.rmtree(entry)
        print(f"qa: removed stale quick-boot snapshot {entry.name}")
    for ready in avd_dir.glob(f"{SNAPSHOT_PREFIX}*.ready"):
        if ready.name.removesuffix(".ready") not in kept:
            ready.unlink()
    return 0


def stale_snapshot_tags(listing: str, avd_dir: Path, keep: str, loaded: set[str]) -> list[str]:
    """Names of baukit qcow2 snapshot tags whose snapshot directory was pruned.

    `listing` is `emu avd snapshot list` output. Deleting only the directory leaves the tag and
    its VM state in every qcow2 overlay, and a read-only launch copies those overlays.
    """
    tags = {fields[1] for line in listing.splitlines() if len(fields := line.split()) > 1}
    return sorted(
        tag
        for tag in tags
        if tag.startswith(SNAPSHOT_PREFIX)
        and tag not in {keep, *loaded}
        and not (avd_dir / "snapshots" / tag).is_dir()
    )


def attached(adb: str, serial: str, timeout: float) -> int:
    try:
        result = run_command(
            [adb, "-s", serial, "get-state"],
            capture_output=True,
            text=True,
            timeout=timeout,
        )
    except subprocess.TimeoutExpired:
        return 124
    return 0 if result.returncode == 0 and result.stdout.strip() == "device" else 1


@dataclass(frozen=True)
class MaestroTargets:
    """Serials one Maestro run requests, how long they may be off adb, and how long others may."""

    serials: tuple[str, ...]
    grace: float
    foreign_limit: float
    own_only: bool = False


def transport_states(adb: str, timeout: float) -> dict[str, str] | None:
    try:
        result = run_command([adb, "devices"], capture_output=True, text=True, timeout=timeout)
    except subprocess.TimeoutExpired:
        return None
    if result.returncode != 0:
        return None
    states = {}
    for line in result.stdout.splitlines():
        serial, separator, state = line.partition("\t")
        if separator:
            states[serial] = state.strip()
    return states


def unready_transports(
    states: dict[str, str] | None, serials: tuple[str, ...]
) -> tuple[list[str], list[str]]:
    if states is None:
        return ["adb devices did not answer"], []
    own = [
        f"{serial} is {states.get(serial, 'not listed')} on adb"
        for serial in serials
        if states.get(serial) != READY_STATE
    ]
    foreign = [
        f"{serial} ({state}, not this run's)"
        for serial, state in sorted(states.items())
        if serial not in serials and state != READY_STATE
    ]
    return own, foreign


def await_maestro_devices(
    adb: str, targets: MaestroTargets, probe_timeout: float, *, timing: Timing = SYSTEM_TIMING
) -> int:
    """Waits until every transport the shared adb server lists is in state `device`.

    Maestro 2.8.0 opens a transport to every serial adb lists. One that is offline, for example
    another session's emulator while it boots or stops, makes it report every Android device as
    not connected. The run's own serials may be off adb for `grace`, other transports for
    `foreign_limit`.
    """
    started = timing.clock()
    own_since = None
    announced = False
    while True:
        own, foreign = unready_transports(transport_states(adb, probe_timeout), targets.serials)
        if targets.own_only:
            foreign = []
        if not own and not foreign:
            return 0
        now = timing.clock()
        if not own:
            own_since = None
        elif own_since is None:
            own_since = now
        limit, elapsed = (
            (targets.grace, now - own_since)
            if own_since is not None
            else (targets.foreign_limit, now - started)
        )
        if elapsed >= limit:
            break
        if foreign and not announced:
            print(
                f"qa: waiting for {', '.join(foreign)} on adb; {MAESTRO_LISTING}", file=sys.stderr
            )
            announced = True
        timing.sleep(min(poll_interval(), limit - elapsed))
    for problem in own:
        print(f"qa: {problem} after {limit:g} s; Maestro needs state device", file=sys.stderr)
    if own:
        return 1
    print(
        f"qa: adb still lists {', '.join(foreign)} after {limit:g} s; {MAESTRO_LISTING}",
        file=sys.stderr,
    )
    return FOREIGN_UNREADY_STATUS


def report_unready_transports(adb: str, serials: tuple[str, ...], probe_timeout: float) -> int:
    own, foreign = unready_transports(transport_states(adb, probe_timeout), serials)
    if own or foreign:
        print(f"qa: adb now reports {', '.join(own + foreign)}; {MAESTRO_LISTING}", file=sys.stderr)
    return 0


def console_port_open(serial: str) -> bool:
    match = SERIAL_PATTERN.match(serial)
    if match is None:
        return False
    try:
        with socket.create_connection((LOOPBACK, int(match[1])), timeout=CONSOLE_CONNECT_TIMEOUT):
            return True
    except OSError:
        return False


def adb_lists(adb: str, serial: str, timeout: float) -> bool | None:
    try:
        result = run_command([adb, "devices"], capture_output=True, text=True, timeout=timeout)
    except subprocess.TimeoutExpired:
        return None
    if result.returncode != 0:
        print("qa: Android shutdown probe failed", file=sys.stderr)
        raise ChildProcessError(result.returncode)
    return any(line.split()[:1] == [serial] for line in result.stdout.splitlines())


def open_relay_ports(serial: str) -> set[int]:
    match = SERIAL_PATTERN.match(serial)
    if match is None:
        return set()
    ports = emulator_ports(int(match.group(1)))
    return occupied_ports({ports["adb"], ports["adb relay"]})


def wait_for_stop(
    adb: str,
    emulator: Emulator,
    probe_timeout: float,
    stop_timeout: float,
    *,
    timing: Timing = SYSTEM_TIMING,
) -> int:
    """Waits until adb forgot the serial, its ports closed and the qemu process exited.

    qemu closes its console about a second before it exits and may take up to 20 s to
    shut down, still holding the AVD's files, so the next emulator waits for `pid` to
    exit. Where the kernel does not end android-adb-relay.py with the emulator, it holds the adb
    port a moment longer. A probe that times out under load is retried until the stop deadline.
    """
    serial, pid = emulator.serial, emulator.pid
    started = timing.clock()
    deadline = started + stop_timeout
    listed: bool | None = None
    console = running = False
    relay_ports: set[int] = set()
    while (remaining := deadline - timing.clock()) > 0:
        try:
            listed = adb_lists(adb, serial, min(probe_timeout, remaining))
        except ChildProcessError as failure:
            return int(failure.args[0])
        console = listed is False and console_port_open(serial)
        running = listed is False and not console and pid is not None and process_running(pid)
        if listed is False and not console and not running:
            relay_ports = open_relay_ports(serial)
        if listed is False and not console and not running and not relay_ports:
            print(f"qa: {serial} stopped after {timing.clock() - started:.1f} s", file=sys.stderr)
            return 0
        timing.sleep(min(poll_interval(), max(0, deadline - timing.clock())))
    state = "adb probes timed out" if listed is None else "still listed by adb"
    if console:
        state = "still holding its console port"
    elif running:
        state = f"qemu process {pid} still running"
    elif relay_ports:
        state = f"its adb relay still holds {', '.join(map(str, sorted(relay_ports)))}"
    print(f"qa: {serial} did not stop within {stop_timeout:g} s ({state})", file=sys.stderr)
    return 124


@dataclass(frozen=True)
class Health:
    status: int
    lines: list[str]
    only_anrs: bool = False
    last_anr: str = ""


def health_result(status: int, serial: str, lines: list[str], report: Path | None) -> int:
    if status:
        print("\n".join(lines), file=sys.stderr)
    if report is not None:
        report.parent.mkdir(parents=True, exist_ok=True)
        with report.open("a") as output:
            output.write(
                f"{time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime())} {serial} status={status}\n"
            )
            output.write("\n".join(lines) + "\n")
    return status


def anr_details(adb: str, serial: str, timeout: float) -> tuple[list[str], set[str]]:
    try:
        result = run_command(
            [adb, "-s", serial, "shell", "dumpsys", "activity", "lastanr"],
            capture_output=True,
            text=True,
            timeout=timeout,
        )
    except subprocess.TimeoutExpired:
        return ["qa: Android ANR diagnostics timed out"], set()
    if result.returncode != 0:
        return [f"qa: Android ANR diagnostics failed: exit {result.returncode}"], set()
    prefixes = (ANR_TIME, "ANR in ", "PID:", "Reason:", "ErrorId:", "Frozen:")
    lines = [line for line in result.stdout.splitlines() if line.strip().startswith(prefixes)]
    packages = {
        package
        for package in CRITICAL_PACKAGES
        for line in lines
        if re.search(rf"(?<![\w.]){re.escape(package)}(?![\w.])", line)
    }
    return lines, packages


def anr_token(details: list[str]) -> str:
    """The time of the last ANR in a form that fits into a system property, empty without one."""
    line = next((line.strip() for line in details if line.strip().startswith(ANR_TIME)), "")
    return re.sub(r"\W+", "-", line.removeprefix(ANR_TIME)).strip("-")


def anr_was_accepted(adb: str, serial: str, timeout: float, details: list[str]) -> bool:
    token = anr_token(details)
    accepted = token and shell(adb, serial, timeout, "getprop", ACCEPTED_ANR_PROPERTY)
    return bool(accepted) and accepted.strip() == token


def check_health(adb: str, serial: str, timeout: float, report: Path | None = None) -> int:
    health = read_health(adb, serial, timeout)
    return health_result(health.status, serial, health.lines, report)


def wait_until_ready(
    adb: str, serial: str, probe_timeout: float, idle_timeout: float, report: Path | None = None
) -> int:
    """Waits until the system UI answers, within the idle limit, and closes the boot's records.

    Android still starts its services after `sys.boot_completed`. An ANR from that time says that
    the boot was slow. It fails nothing once the system UI answers, and later health checks do not
    see it. A crash still fails.
    """
    waited = wait_for_idle(adb, serial, probe_timeout, idle_timeout)
    health = read_health(adb, serial, probe_timeout)
    if waited == DEVICE_GONE_STATUS:
        return health_result(waited, serial, health.lines, report)
    if waited:
        unready = f"qa: the system UI of {serial} was not ready after {idle_timeout:g} s"
        return health_result(waited, serial, [unready, *health.lines], report)
    if not health.only_anrs:
        return health_result(health.status, serial, health.lines, report)
    if not accept_anrs(adb, serial, probe_timeout, health):
        print(f"qa: could not clear the ANRs of the boot of {serial}", file=sys.stderr)
        return health_result(1, serial, health.lines, report)
    print(
        f"qa: {serial} recovered from an ANR during its boot, which does not count against the run",
        file=sys.stderr,
    )
    print("\n".join(health.lines), file=sys.stderr)
    return health_result(0, serial, health.lines, report)


def accept_anrs(adb: str, serial: str, timeout: float, health: Health) -> bool:
    """`logcat -c` does not touch the record that `dumpsys activity lastanr` keeps for hours."""
    token = health.last_anr
    if token and shell(adb, serial, timeout, "setprop", ACCEPTED_ANR_PROPERTY, token) is None:
        return False
    return shell(adb, serial, timeout, "logcat", "-b", "events", "-c") is not None


def read_health(adb: str, serial: str, timeout: float) -> Health:
    try:
        result = run_command(
            [adb, "-s", serial, "logcat", "-d", "-b", "events", "-s", "am_anr", "am_crash"],
            capture_output=True,
            text=True,
            timeout=timeout,
        )
    except subprocess.TimeoutExpired:
        return Health(124, ["qa: Android system health probe timed out"])
    if result.returncode != 0:
        reason = (result.stderr or "").strip() or f"exit {result.returncode}"
        return Health(result.returncode, [f"qa: Android system health probe failed: {reason}"])
    evidence = []
    anr_packages = set()
    crashed = False
    for line in result.stdout.splitlines():
        fields = line.partition("[")[2].split(",")
        if len(fields) >= MIN_EVENT_FIELDS and fields[2].strip() in CRITICAL_PACKAGES:
            package = fields[2].strip()
            evidence.extend((f"qa: Android system process is unhealthy: {package}", line))
            if "am_anr" in line:
                anr_packages.add(package)
            else:
                crashed = True
    details, dumpsys_packages = anr_details(adb, serial, timeout)
    if dumpsys_packages and anr_was_accepted(adb, serial, timeout, details):
        details, dumpsys_packages = [], set()
    if anr_packages and not anr_packages & dumpsys_packages:
        evidence.append(
            "qa: logcat am_anr shows the ANR above; dumpsys lastanr has no record of it"
        )
    for package in sorted(dumpsys_packages - anr_packages):
        evidence.append(f"qa: dumpsys lastanr reports an ANR in {package}")
    if dumpsys_packages or (anr_packages and details[:1] and details[0].startswith("qa: ")):
        evidence.extend(details)
    only_anrs = bool(evidence) and not crashed
    return Health(int(bool(evidence)), evidence, only_anrs, anr_token(details))


def timed_mode(name: str, setting: str, default: float, action):
    def run(probe_timeout: float) -> int:
        return action(sys.argv[2], sys.argv[3], probe_timeout, timeout_setting(setting, default))

    return name, run


def wifi_summary(status: str) -> str:
    return " | ".join(status.strip().splitlines()[:WIFI_STATUS_LINES]) or "none"


def check_health_mode(probe_timeout: float) -> int:
    report = Path(sys.argv[4]) if len(sys.argv) > HEALTH_BASE_ARGUMENTS else None
    return check_health(sys.argv[2], sys.argv[3], probe_timeout, report)


def wait_until_ready_mode(probe_timeout: float) -> int:
    report = Path(sys.argv[4]) if len(sys.argv) > HEALTH_BASE_ARGUMENTS else None
    idle_timeout = timeout_setting("BAUKIT_QA_IDLE_TIMEOUT_SECONDS", DEFAULT_IDLE_TIMEOUT)
    return wait_until_ready(sys.argv[2], sys.argv[3], probe_timeout, idle_timeout, report)


def systemui_answers_mode(probe_timeout: float) -> int:
    return int(not systemui_answers(sys.argv[2], sys.argv[3], probe_timeout))


def wait_for_boot_mode(probe_timeout: float) -> int:
    pid_argument = sys.argv[4] if len(sys.argv) > BOOT_BASE_ARGUMENTS else ""
    boot_timeout = timeout_setting("BAUKIT_QA_BOOT_TIMEOUT_SECONDS", DEFAULT_BOOT_TIMEOUT)
    pid = int(pid_argument) if pid_argument else None
    return wait_for_boot(sys.argv[2], sys.argv[3], probe_timeout, boot_timeout, pid)


def wait_for_stop_mode(probe_timeout: float) -> int:
    pid_argument = sys.argv[4] if len(sys.argv) > BOOT_BASE_ARGUMENTS else ""
    stop_timeout = timeout_setting("BAUKIT_QA_STOP_TIMEOUT_SECONDS", DEFAULT_STOP_TIMEOUT)
    pid = int(pid_argument) if pid_argument else None
    return wait_for_stop(sys.argv[2], Emulator(sys.argv[3], pid), probe_timeout, stop_timeout)


def snapshot_name_mode(_probe_timeout: float) -> int:
    config, sdk_root, schema, *emulator_args = sys.argv[2:]
    print(snapshot_name(Path(config), Path(sdk_root), schema, *emulator_args))
    return 0


def save_snapshot_mode(_probe_timeout: float) -> int:
    timeout = timeout_setting(ADB_TIMEOUT_SETTING, DEFAULT_COMMAND_TIMEOUT)
    return save_snapshot(sys.argv[2], sys.argv[3], sys.argv[4], timeout)


def prune_snapshots_mode(_probe_timeout: float) -> int:
    return prune_snapshots(Path(sys.argv[2]), sys.argv[3], loaded_snapshots(sys.argv[4]))


def stale_snapshot_tags_mode(_probe_timeout: float) -> int:
    avd_dir, keep, avd_name = Path(sys.argv[2]), sys.argv[3], sys.argv[4]
    for tag in stale_snapshot_tags(sys.stdin.read(), avd_dir, keep, loaded_snapshots(avd_name)):
        print(tag)
    return 0


def attached_mode(probe_timeout: float) -> int:
    return attached(sys.argv[2], sys.argv[3], probe_timeout)


def await_devices_mode(probe_timeout: float) -> int:
    foreign_limit = timeout_setting("BAUKIT_QA_BOOT_TIMEOUT_SECONDS", DEFAULT_BOOT_TIMEOUT)
    args = sys.argv[2:]
    own_only = False
    if args and args[0] == "--own-only":
        own_only = True
        args = args[1:]
    targets = MaestroTargets(tuple(args[2:]), float(args[1]), foreign_limit, own_only=own_only)
    return await_maestro_devices(args[0], targets, probe_timeout)


def report_unready_mode(probe_timeout: float) -> int:
    return report_unready_transports(sys.argv[2], tuple(sys.argv[3:]), probe_timeout)


def load_per_core() -> float:
    return os.getloadavg()[0] / (os.cpu_count() or 1)


def wait_for_load(
    limit: float,
    wait_timeout: float,
    read_load: Callable[[], float] = load_per_core,
    timing: Timing = SYSTEM_TIMING,
) -> int:
    deadline = timing.clock() + wait_timeout
    load = read_load()
    if load <= limit:
        return 0
    print(
        f"qa: host load is {load:.2f} per core,"
        f" above BAUKIT_QA_ANDROID_MAX_LOAD_PER_CORE={limit:g};"
        f" waiting up to {wait_timeout:g} s before starting emulators",
        file=sys.stderr,
    )
    while (remaining := deadline - timing.clock()) > 0:
        timing.sleep(min(LOAD_POLL_INTERVAL, remaining))
        load = read_load()
        if load <= limit:
            print(f"qa: host load fell to {load:.2f} per core", file=sys.stderr)
            return 0
    print(
        f"qa: host load stayed above {limit:g} per core for {wait_timeout:g} s (now {load:.2f});"
        " emulators under this load hit input ANRs, so none were started."
        " Retry when the host is quieter or raise BAUKIT_QA_ANDROID_MAX_LOAD_PER_CORE",
        file=sys.stderr,
    )
    return 1


def wait_for_load_mode(_probe_timeout: float) -> int:
    limit = timeout_setting("BAUKIT_QA_ANDROID_MAX_LOAD_PER_CORE", DEFAULT_MAX_LOAD_PER_CORE)
    wait_timeout = timeout_setting("BAUKIT_QA_ANDROID_LOAD_WAIT_SECONDS", DEFAULT_LOAD_WAIT_TIMEOUT)
    return wait_for_load(limit, wait_timeout)


@dataclass(frozen=True)
class SpareLimits:
    """The strict gate's quiet-host check: half of each default admission limit, banded by 0.2."""

    max_load_per_core: float = 0.6
    max_runnable_per_core: float = 0.8
    min_mem_available_percent: float = 36.0
    max_psi_some_avg10: float = 16.0


def meminfo_kib(text: str, key: str) -> int | None:
    for line in text.splitlines():
        name, _, rest = line.partition(":")
        if name == key and rest.split():
            return int(rest.split()[0])
    return None


def psi_some_avg10(text: str) -> float | None:
    some = next((line for line in text.splitlines() if line.startswith("some ")), "")
    for field in some.split()[1:]:
        key, _, value = field.partition("=")
        if key == "avg10":
            return float(value)
    return None


def read_optional(path: Path) -> str | None:
    try:
        return path.read_text()
    except OSError:
        return None


SPARE_LIMITS = SpareLimits()


def memory_reason(meminfo: str, limits: SpareLimits) -> str | None:
    total, available = meminfo_kib(meminfo, "MemTotal"), meminfo_kib(meminfo, "MemAvailable")
    if not total or available is None:
        return None
    percent = available * 100 / total
    return f"MemAvailable {percent:.0f}%" if percent < limits.min_mem_available_percent else None


def pressure_reasons(proc: Path, cores: int, limits: SpareLimits = SPARE_LIMITS) -> list[str]:
    fields = (proc / "loadavg").read_text().split()
    load = float(fields[0]) / cores
    runnable = int(fields[3].split("/")[0]) / cores
    reasons = []
    if load > limits.max_load_per_core:
        reasons.append(f"load {load:.2f} per core")
    if runnable > limits.max_runnable_per_core:
        reasons.append(f"runnable {runnable:.2f} per core")
    memory = memory_reason(read_optional(proc / "meminfo") or "", limits)
    if memory:
        reasons.append(memory)
    for name in ("cpu", "memory", "io"):
        text = read_optional(proc / "pressure" / name)
        value = psi_some_avg10(text) if text else None
        if value is not None and value > limits.max_psi_some_avg10:
            reasons.append(f"psi {name} {value:.2f}")
    return reasons


def spare_capacity_mode(_probe_timeout: float) -> int:
    try:
        reasons = pressure_reasons(proc_root(), os.cpu_count() or 1)
    except (OSError, ValueError, IndexError) as error:
        print(f"host pressure unreadable ({error})")
        return 1
    if reasons:
        print(", ".join(reasons))
        return 1
    return 0


MODES = dict(
    [
        ("--check-health", check_health_mode),
        ("--wait-until-ready", wait_until_ready_mode),
        ("--systemui-answers", systemui_answers_mode),
        timed_mode(
            "--wait-for-idle", "BAUKIT_QA_IDLE_TIMEOUT_SECONDS", DEFAULT_IDLE_TIMEOUT, wait_for_idle
        ),
        timed_mode("--settle", "BAUKIT_QA_SETTLE_TIMEOUT_SECONDS", DEFAULT_SETTLE_TIMEOUT, settle),
        ("--snapshot-name", snapshot_name_mode),
        ("--save-snapshot", save_snapshot_mode),
        ("--prune-snapshots", prune_snapshots_mode),
        ("--stale-snapshot-tags", stale_snapshot_tags_mode),
        timed_mode(
            "--wait-for-wifi-route",
            "BAUKIT_QA_WIFI_TIMEOUT_SECONDS",
            DEFAULT_WIFI_TIMEOUT,
            wait_for_wifi_route,
        ),
        timed_mode(
            "--warm-keyboard",
            "BAUKIT_QA_KEYBOARD_TIMEOUT_SECONDS",
            DEFAULT_KEYBOARD_TIMEOUT,
            warm_keyboard,
        ),
        ("--attached", attached_mode),
        ("--await-devices", await_devices_mode),
        ("--report-unready", report_unready_mode),
        ("--wait-for-stop", wait_for_stop_mode),
        ("--wait-for-boot", wait_for_boot_mode),
        ("--wait-for-load", wait_for_load_mode),
        ("--spare-capacity", spare_capacity_mode),
        ("--seed-clone", seed_clone_mode),
        ("--free-console-port", free_console_port_mode),
        ("--require-free-ports", require_free_ports_mode),
    ]
)


def run_adb_command(probe_timeout: float) -> int:
    try:
        command_timeout = timeout_setting(ADB_TIMEOUT_SETTING, DEFAULT_COMMAND_TIMEOUT)
        return run_command(sys.argv[1:], timeout=command_timeout).returncode
    except subprocess.TimeoutExpired:
        print(f"qa: ADB command timed out: {' '.join(sys.argv[1:])}", file=sys.stderr)
        return 124


def main() -> int:
    probe_timeout = timeout_setting(ADB_TIMEOUT_SETTING, DEFAULT_PROBE_TIMEOUT)
    return MODES.get(sys.argv[1], run_adb_command)(probe_timeout)


if __name__ == "__main__":
    raise SystemExit(main())
