from __future__ import annotations

import os
import shutil
import tempfile
import unittest
from pathlib import Path

from process_runner import run_process

SCRIPT = Path(__file__).with_name("schemathesis-nightly.sh")
FUZZING_FAILED = 1
RUN_TIMEOUT_SECONDS = 60
FAKE_DOCKER = f"""#!/bin/sh
echo "$*" >> "$FAKE_DOCKER_CALLS"
case "$*" in *" --inside "*) exit {FUZZING_FAILED} ;; esac
"""
FAKE_READINESS_AND_LOGIN = """#!/bin/sh
cat > /dev/null
until [ -s "${0%/*}/api.url" ]; do sleep 0.01; done
echo token
"""
RECORD_URL = """#!/bin/sh
echo "$PLATFORM_FIXTURE__DATABASE__URL" > "$0.url"
"""
FAKE_SCHEMATHESIS = f"""#!/bin/sh
echo "$2" >> "$FAKE_SCHEMATHESIS_CONFIGS"
case "$2" in *"/$FAILING_CONFIG") exit {FUZZING_FAILED} ;; esac
"""


def write_programs(programs: dict[Path, str]) -> None:
    for path, text in programs.items():
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
        path.chmod(0o755)


class StackCleanupTest(unittest.TestCase):
    def test_a_failed_run_removes_its_stack_and_keeps_the_exit_status(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / "repository"
            programs = Path(directory) / "bin"
            calls = Path(directory) / "calls"
            write_programs(
                {
                    programs / "docker": FAKE_DOCKER,
                    programs / "cargo": "#!/bin/sh\n",
                    root / "cli" / "target" / "debug" / "baukit": "#!/bin/sh\n",
                }
            )
            (root / "scripts" / "schemathesis").mkdir(parents=True)
            shutil.copy(
                SCRIPT.with_name("schemathesis") / "seed.sql", root / "scripts/schemathesis"
            )
            for helper in ("own-session.sh", "docker-retry.sh"):
                shutil.copy(SCRIPT.with_name(helper), root / "scripts")
            script = shutil.copy(SCRIPT, root / "scripts")
            environment = {
                **os.environ,
                "PATH": f"{programs}{os.pathsep}{os.environ['PATH']}",
                "FAKE_DOCKER_CALLS": str(calls),
                "TMPDIR": directory,
            }
            run = run_process(["sh", str(script)], env=environment, capture_output=True, text=True)
            started, migrated, seeded, fuzzed, removed = calls.read_text().splitlines()
        stack = started.partition(" up ")[0]
        self.assertEqual(run.returncode, FUZZING_FAILED, run.stderr)
        self.assertTrue(migrated.startswith(f"{stack} exec --no-TTY fuzz "))
        self.assertTrue(seeded.startswith(f"{stack} exec --no-TTY postgres psql "))
        self.assertTrue(fuzzed.startswith(f"{stack} exec "))
        self.assertEqual(removed, f"{stack} down --volumes --remove-orphans")


class FuzzRunsTest(unittest.TestCase):
    def fuzz(self, failing_config: str) -> tuple[int, list[str]]:
        with tempfile.TemporaryDirectory() as directory:
            programs = Path(directory) / "bin"
            configs = Path(directory) / "configs"
            write_programs(
                {
                    programs / "python3": FAKE_READINESS_AND_LOGIN,
                    programs / "st": FAKE_SCHEMATHESIS,
                    programs / "migrate": RECORD_URL,
                    programs / "api": RECORD_URL,
                }
            )
            environment = {
                **os.environ,
                "PATH": f"{programs}{os.pathsep}{os.environ['PATH']}",
                "FAKE_SCHEMATHESIS_CONFIGS": str(configs),
                "FAILING_CONFIG": failing_config,
            }
            root = SCRIPT.parent.parent
            run_process(
                ["sh", str(SCRIPT), "--migrate", str(programs)], env=environment, check=True
            )
            run = run_process(
                ["sh", str(SCRIPT), "--inside", str(root), directory, str(programs), directory],
                env=environment,
                capture_output=True,
                text=True,
                timeout=RUN_TIMEOUT_SECONDS,
            )
            address = "postgres:5432/platform_fixture"
            for binary, login in (("migrate", "app"), ("api", "platform_fixture_app")):
                url = (programs / f"{binary}.url").read_text().strip()
                self.assertEqual(url, f"postgres://{login}:app@{address}")
            return run.returncode, configs.read_text().splitlines()

    def test_the_account_is_erased_after_the_other_operations_were_fuzzed(self) -> None:
        status, configs = self.fuzz(failing_config="none")
        self.assertEqual(status, 0)
        self.assertEqual([Path(config).name for config in configs], ["api.toml", "erasure.toml"])
        self.assertTrue(all(Path(config).is_file() for config in configs))

    def test_a_failure_in_either_run_fails_the_step_after_both_ran(self) -> None:
        for failing in ("api.toml", "erasure.toml"):
            with self.subTest(failing):
                status, configs = self.fuzz(failing_config=failing)
                self.assertEqual(status, FUZZING_FAILED)
                self.assertEqual(len(configs), 2)


if __name__ == "__main__":
    unittest.main()
