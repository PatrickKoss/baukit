import os
import shutil
import tempfile
import unittest
from pathlib import Path

from process_runner import run_process

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts/trace-e2e.sh"
JOBS = Path("crates/baukit-jobs/src")
SESSION = Path("crates/baukit-auth/src/browser_session/service.rs")
JOBS_FILES = (JOBS / "store.rs", JOBS / "store/lease.rs")


def scrubbed_env() -> dict[str, str]:
    return {
        key: value
        for key, value in os.environ.items()
        if not key.startswith(("BAUKIT_", "PRUEFSTAND_", "TRACE_E2E_", "E2E_"))
    }


def run(*args: str) -> tuple[int, str]:
    result = run_process(
        ["bash", str(SCRIPT), *args],
        capture_output=True,
        text=True,
        env=scrubbed_env(),
        timeout=60,
    )
    return result.returncode, result.stdout + result.stderr


class TraceE2eRevertTest(unittest.TestCase):
    def setUp(self) -> None:
        self.rust = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.rust)
        for relative in (*JOBS_FILES, SESSION):
            target = self.rust / relative
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(ROOT / "rust" / relative, target)

    def test_joblease_revert_drops_every_attempt_predicate(self) -> None:
        code, output = run("revert", "joblease-attempt", str(self.rust))
        self.assertEqual(code, 0, output)
        for relative in JOBS_FILES:
            original = (ROOT / "rust" / relative).read_text()
            reverted = (self.rust / relative).read_text()
            self.assertIn("attempts = $", original)
            self.assertNotIn("attempts = $", reverted)
        self.assertEqual((self.rust / SESSION).read_text(), (ROOT / "rust" / SESSION).read_text())

    def test_bff_revert_awaits_the_refresh_inline(self) -> None:
        code, output = run("revert", "bff-inline-refresh", str(self.rust))
        self.assertEqual(code, 0, output)
        reverted = (self.rust / SESSION).read_text()
        self.assertIn(
            "tokio::spawn(async move { service.refresh_detached",
            (ROOT / "rust" / SESSION).read_text(),
        )
        self.assertNotIn("service.refresh_detached(&credential)", reverted)
        self.assertIn("self.refresh_detached(credential).await", reverted)

    def test_revert_fails_when_the_fixed_code_moved(self) -> None:
        (self.rust / SESSION).write_text("fn refresh() {}\n")
        code, output = run("revert", "bff-inline-refresh", str(self.rust))
        self.assertEqual(code, 2)
        self.assertIn("did not apply", output)

    def test_unknown_revert_is_a_usage_error(self) -> None:
        code, output = run("revert", "nothing", str(self.rust))
        self.assertEqual(code, 2)
        self.assertIn("unknown revert nothing", output)


class TraceE2eUsageTest(unittest.TestCase):
    def test_missing_arguments_print_usage(self) -> None:
        code, output = run("run")
        self.assertEqual(code, 2)
        self.assertIn("scripts/trace-e2e.sh run FIXTURE OUT SCENARIO [REVERT]", output)

    def test_unknown_scenario_is_rejected_before_docker(self) -> None:
        with tempfile.TemporaryDirectory() as fixture, tempfile.TemporaryDirectory() as out:
            code, output = run("run", fixture, out, "meteor")
        self.assertEqual(code, 2)
        self.assertIn("unknown scenario meteor", output)


if __name__ == "__main__":
    unittest.main()
