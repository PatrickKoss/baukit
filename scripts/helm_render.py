import functools
import subprocess

from process_runner import run_process


@functools.cache
def helm_template(*command: str) -> subprocess.CompletedProcess[str]:
    """Runs one `helm template` command once per test process; later calls reuse its output."""
    return run_process(list(command), capture_output=True, text=True, check=False)
