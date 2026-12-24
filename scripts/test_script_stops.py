"""A stop signal at the two worst moments: a child has just started, or its lock is taken."""

from __future__ import annotations

import contextlib
import importlib.util
import io
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from collections.abc import Callable, Iterator
from pathlib import Path
from unittest import mock

import proof_kani
import proof_scratch
from test_verification_scripts import load

ROOT = Path(__file__).resolve().parents[1]
STRICT_SCRIPTS = ROOT / "templates/common/__strict__/scripts"
SLEEP_SECONDS = 60
SILENT_SLEEP = ["sh", "-c", f"exec sleep {SLEEP_SECONDS} >&- 2>&-"]
SLEEPER = f"#!/bin/sh\nexec sleep {SLEEP_SECONDS}\n"


def load_file(name: str, path: Path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    with mock.patch.object(sys, "path", [*sys.path, str(path.parent)]):
        spec.loader.exec_module(module)
    return module


runner_tests = load_file("runner_tests", ROOT / "templates/common/scripts/process_runner.test.py")
gate = load_file("gate", STRICT_SCRIPTS / "gate.py")
host_lock = load_file(
    "android_host_lock", ROOT / "templates/mobile/mobile/scripts/qa/android-host-lock.py"
)
mutants = load("mutants")
stack = load("web-session-stack")
smoke = load("mcp-remote-smoke")

StoppedAtTheStart = runner_tests.StoppedAtTheStart
StoppedWhenLocked = runner_tests.StoppedWhenLocked
BOTH_MOMENTS = (StoppedAtTheStart, StoppedWhenLocked)
# Nothing answers on these ports, so a wait for readiness goes on until the signal.
SILENT_PORTS = smoke.FixturePorts(api=1, ops=1, keycloak=1)


class ScriptStopTest(runner_tests.StopSignalCase):
    def setUp(self) -> None:
        super().setUp()
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)

    @contextlib.contextmanager
    def patched(self, module: object, **replacements: object) -> Iterator[None]:
        with contextlib.ExitStack() as patches:
            for name, replacement in replacements.items():
                patches.enter_context(mock.patch.object(module, name, replacement))
            yield

    def sleeper(self, path: str) -> Path:
        """A program at this path that stops only at a signal."""
        program = self.root / path
        program.parent.mkdir(parents=True, exist_ok=True)
        program.write_text(SLEEPER)
        program.chmod(0o755)
        return program

    def assert_ends_its_child(
        self, run: Callable[[], object], kinds: tuple[type, ...] = BOTH_MOMENTS
    ) -> None:
        for kind in kinds:
            with (
                self.subTest(run=run.__name__, kind=kind.__name__),
                contextlib.redirect_stdout(io.StringIO()),
                self.ends_its_child(kind),
            ):
                run()

    def test_a_proof_run(self) -> None:
        def run() -> None:
            proof_scratch.execute(SILENT_SLEEP, self.root, {}, SLEEP_SECONDS)

        self.assert_ends_its_child(run)

    def run_kani(self) -> None:
        target = proof_kani.KaniTarget("demo", self.root, None, (), ("proof",))
        with self.patched(proof_kani, kani_command=lambda *_: SILENT_SLEEP):
            proof_kani.run_targets([target], 1, SLEEP_SECONDS, {})

    def test_a_kani_run(self) -> None:
        self.assert_ends_its_child(self.run_kani)

    def test_a_kani_run_whose_registry_is_locked(self) -> None:
        class LockedRegistry(proof_kani.ProcessRegistry):
            def __init__(self) -> None:
                super().__init__()
                self._lock = runner_tests.StopsWhenLocked(self._lock)

        with self.patched(proof_kani, ProcessRegistry=LockedRegistry):
            self.assert_ends_its_child(self.run_kani, (subprocess.Popen,))

    def cargo_run(self) -> mutants.CargoRun:
        run = mutants.CargoRun("cli", "demo", "diff", self.root / "out", [])
        (run.copy / run.workspace).mkdir(parents=True, exist_ok=True)
        run.output.mkdir(exist_ok=True)
        return run

    def test_the_programs_of_a_mutation_run(self) -> None:
        self.sleeper("bin/cargo")
        self.sleeper("bin/corepack")
        (self.root / mutants.TYPESCRIPT).mkdir()
        (self.root / mutants.SETTINGS).parent.mkdir()
        shutil.copy(ROOT / mutants.SETTINGS, self.root / mutants.SETTINGS)

        def run_cargo() -> None:
            mutants.run_cargo_mutants(None, self.cargo_run())

        def run_unmutated() -> None:
            mutants.run_without_mutant(
                self.cargo_run(),
                {},
                time.monotonic() + SLEEP_SECONDS,
                self.root / "out" / mutants.UNMUTATED_LOG,
                SILENT_SLEEP,
            )

        def run_stryker() -> None:
            mutants.run_turbo_mutate(["demo"], [])

        with (
            self.patched(
                mutants,
                ROOT=self.root,
                STOP_GRACE_SECONDS=SLEEP_SECONDS,
                sync_copy=lambda _: None,
                policy_tools=dict,
                install_stryker=lambda: None,
                test_features=lambda *_: [],
                jobserver_tasks=lambda: "1",
            ),
            mock.patch.dict("os.environ", PATH=f"{self.root / 'bin'}:/usr/bin:/bin"),
        ):
            for run in (run_cargo, run_unmutated, run_stryker):
                self.assert_ends_its_child(run)

    def test_the_backend_of_the_browser_stack(self) -> None:
        self.sleeper("bin/api")
        (self.root / "backend").mkdir()
        (self.root / "backend/image-smoke.env").write_text("APP__AUTH__AUDIENCE=app-backend\n")

        def run() -> None:
            stack.run_inside(self.root, self.root / "bin", SILENT_PORTS)

        with self.patched(stack, run_process=mock.Mock(), run_to_its_end=mock.Mock()):
            self.assert_ends_its_child(run)

    def test_the_backend_of_the_mcp_smoke_test(self) -> None:
        self.sleeper("backend/target/debug/api")

        def run() -> None:
            smoke.run_backend(self.root, ROOT, SILENT_PORTS)

        with self.patched(smoke, run_process=mock.Mock()):
            self.assert_ends_its_child(run)

    def test_the_teardown_of_a_gate(self) -> None:
        self.sleeper("steps")
        planned = gate.plan([], gate.Selection(True, []))
        budget = gate.CoreBudget(1, None, 1024, gate.EmulatorReserve(1))
        context = gate.RunContext([str(self.root / "steps")], self.root, {})
        runner = gate.Runner(planned, context, budget=budget)

        def run() -> None:
            runner.run_teardown("boot", "stop", "ran", lambda: False)

        self.assert_ends_its_child(run)

    def test_the_emulator_stop_of_the_host_lock_holder(self) -> None:
        self.sleeper("android-env.sh")

        def run() -> None:
            host_lock.stop_once(str(self.root), str(self.root / "state"))

        self.assert_ends_its_child(run, (StoppedWhenLocked,))


if __name__ == "__main__":
    unittest.main()
