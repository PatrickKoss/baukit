import contextlib
import os
import shutil
import signal
import subprocess
import threading
import time
from collections.abc import Callable, Iterable, Iterator

STOP_SIGNALS = (signal.SIGHUP, signal.SIGINT, signal.SIGTERM)
POLL_SECONDS = 0.05


def start_process(command: list[str], **options) -> subprocess.Popen:
    executable = shutil.which(command[0])
    if executable is None:
        raise SystemExit(f"{command[0]} is not on PATH")
    argv = [executable, *command[1:]]
    return subprocess.Popen(argv, **options)  # noqa: S603 -- fixed program resolved by shutil.which, argv list, no shell


@contextlib.contextmanager
def stop_signals_held() -> Iterator[None]:
    """Call the handlers of the stop signals after the block instead of inside it.

    `Popen.poll` and a `Popen.wait` with a timeout keep the lock of the process when a handler
    raises inside them. Later calls never see the process end, and a `wait` without a timeout blocks
    forever. A blocked signal would stay blocked in a child that the block starts, so this swaps the
    handlers. Only the main thread runs handlers, so in other threads it does nothing.
    """
    if threading.current_thread() is not threading.main_thread():
        yield
        return
    handlers = {number: signal.getsignal(number) for number in STOP_SIGNALS}
    handlers = {number: handler for number, handler in handlers.items() if callable(handler)}
    arrived: list[int] = []
    set_handlers(dict.fromkeys(handlers, lambda number, _frame: arrived.append(number)))
    try:
        yield
    finally:
        set_handlers(handlers, arrived)


def set_handlers(handlers: dict[int, Callable], arrived: Iterable[int] = ()) -> None:
    """Set all handlers before one of them runs, then deliver the signals that arrived before."""
    blocked = signal.pthread_sigmask(signal.SIG_BLOCK, STOP_SIGNALS)
    try:
        for number, handler in handlers.items():
            signal.signal(number, handler)
        for number in arrived:
            signal.raise_signal(number)
    finally:
        signal.pthread_sigmask(signal.SIG_SETMASK, blocked)


def wait_for_end(process: subprocess.Popen, ends: float | None = None) -> int | None:
    """The exit status, or None when the process still runs at the monotonic time `ends`.

    Unlike with `Popen.wait`, a handler of a stop signal can raise here and the process can still be
    waited for.
    """
    while True:
        with stop_signals_held():
            status = process.poll()
        if status is not None or (ends is not None and time.monotonic() >= ends):
            return status
        time.sleep(POLL_SECONDS)


def children_of(parents: set[int]) -> set[int]:
    if shutil.which("ps") is None:
        return set()
    listing = run_process(["ps", "-A", "-o", "pid=,ppid="], capture_output=True, text=True)
    processes = (map(int, line.split()) for line in listing.stdout.splitlines())
    return {pid for pid, parent in processes if parent in parents}


def signal_in_session(pid: int, session: int, number: signal.Signals) -> bool:
    with contextlib.suppress(ProcessLookupError, PermissionError):
        if os.getsid(pid) == session:
            os.kill(pid, number)
            return True
    return False


def kill_tree(process: subprocess.Popen) -> None:
    """Kills the process and its descendants, except those that moved to a session of their own."""
    try:
        session = os.getsid(process.pid)
    except ProcessLookupError:
        return
    stopped: set[int] = set()
    seen: set[int] = set()
    found = {process.pid}
    while found:
        seen |= found
        stopped |= {pid for pid in found if signal_in_session(pid, session, signal.SIGSTOP)}
        found = children_of(stopped) - seen
    for pid in stopped:
        signal_in_session(pid, session, signal.SIGKILL)


def end_now(process: subprocess.Popen) -> None:
    """Kill the process, with its group when it leads one, and wait until it is gone.

    This needs no lock, so it also works when a signal handler left the one of the process taken.
    """
    with stop_signals_held():
        if process.returncode is not None:
            return
        with contextlib.suppress(ProcessLookupError, PermissionError):
            if os.getpgid(process.pid) == process.pid:
                os.killpg(process.pid, signal.SIGKILL)
            else:
                os.kill(process.pid, signal.SIGKILL)
        with contextlib.suppress(ChildProcessError):
            _, status = os.waitpid(process.pid, 0)
            process.returncode = os.waitstatus_to_exitcode(status)


@contextlib.contextmanager
def running_process(
    command: list[str], stop: Callable[[subprocess.Popen], None] = end_now, **options
) -> Iterator[subprocess.Popen]:
    """A process for the block, which waits for its end.

    When the block raises, `stop` ends the process, and what is left of it gets SIGKILL. That also
    holds for a stop signal that arrives while the process starts.
    """
    process = None
    try:
        with stop_signals_held():
            process = start_process(command, **options)
        yield process
    except BaseException:
        if process is not None:
            try:
                if wait_for_end(process, time.monotonic()) is None:
                    stop(process)
            finally:
                end_now(process)
        raise
    finally:
        if process is not None:
            with process:
                pass


def run_process(
    command: list[str], *, check: bool = False, **options
) -> subprocess.CompletedProcess:
    stdin_data = options.pop("input", None)
    timeout = options.pop("timeout", None)
    if stdin_data is not None:
        options["stdin"] = subprocess.PIPE
    if options.pop("capture_output", False):
        options["stdout"] = subprocess.PIPE
        options["stderr"] = subprocess.PIPE
    with running_process(command, **options) as process:
        try:
            stdout, stderr = process.communicate(stdin_data, timeout=timeout)
        except subprocess.TimeoutExpired:
            with stop_signals_held():
                if process.poll() is None:
                    kill_tree(process)
            raise
    if check and process.returncode:
        raise subprocess.CalledProcessError(
            process.returncode, process.args, output=stdout, stderr=stderr
        )
    return subprocess.CompletedProcess(process.args, process.returncode, stdout, stderr)
