import contextlib
import os
import shutil
import signal
import subprocess


def start_process(command: list[str], **options) -> subprocess.Popen:
    executable = shutil.which(command[0])
    if executable is None:
        raise SystemExit(f"{command[0]} is not on PATH")
    argv = [executable, *command[1:]]
    return subprocess.Popen(argv, **options)  # noqa: S603 -- fixed program resolved by shutil.which, argv list, no shell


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
    with start_process(command, **options) as process:
        try:
            stdout, stderr = process.communicate(stdin_data, timeout=timeout)
        except subprocess.TimeoutExpired:
            if process.poll() is None:
                kill_tree(process)
            raise
        except BaseException:
            process.kill()
            raise
        returncode = process.poll()
    if check and returncode:
        raise subprocess.CalledProcessError(returncode, process.args, output=stdout, stderr=stderr)
    return subprocess.CompletedProcess(process.args, returncode, stdout, stderr)
