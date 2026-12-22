"""Every script that leaves something behind when it is killed ends itself on each stop signal."""

from __future__ import annotations

import re
import unittest
from pathlib import Path

from process_runner import run_process

ROOT = Path(__file__).resolve().parents[1]
STARTS = {
    "a temporary file or folder": r"\bmktemp\b",
    "a container": r"\bdocker run (?:-d|--detach)\b",
    "a cluster or a compose project": r"\bcluster create\b|\bcompose\b.* up\b",
    "a background process": r"(?<![&>])&$",
    "a trap": r"\btrap\s+[^-\s].*\b(?:EXIT|HUP|INT|TERM)\b",
}
STOP_SIGNALS = {"HUP": 129, "INT": 130, "TERM": 143}
EXIT_ONLY_TRAP = re.compile(
    r"\btrap\s+(['\"])\s*exit\s+\d+\s*;?\s*\1\s+[A-Z ]*\b(?:INT|TERM|HUP)\b"
)
BACKGROUND_SUBSHELL = re.compile(r"^( *)\($.*?^\1\) &$", re.MULTILINE | re.DOTALL)
SOURCED = "sourced, and the script that sources it removes what it starts"
KEPT = "what it starts stays up after the script by design"
EMULATORS = "the lease and its keeper end an emulator whose script died"
WITHOUT_STOP_TRAPS = {
    "deploy/platform/local-git-http.sh": SOURCED,
    "scripts/insta-snapshots.sh": SOURCED,
    "scripts/nextest-keycloak.sh": SOURCED,
    "scripts/nextest-postgres.sh": SOURCED,
    "scripts/nextest-redis.sh": SOURCED,
    "scripts/fixture-branches.sh": SOURCED,
    "templates/backend/scripts/gitops-git.sh": SOURCED,
    "deploy/platform/platform-up.sh": KEPT,
    "templates/mobile/mobile/scripts/qa/services.sh": KEPT,
    "deploy/platform/redis-ha/redis-ha.sh": "the first process of a container, which ends with it",
    "scripts/ci-gate.sh": "its EXIT traps remove one folder each, and it starts no process",
    "scripts/expo-android-conformance.sh": EMULATORS,
    "templates/mobile/mobile/Makefile": EMULATORS,
    "templates/mobile/mobile/scripts/qa/android-broker.sh": EMULATORS,
    "templates/mobile/mobile/scripts/qa/android-env.sh": EMULATORS,
    "templates/mobile/mobile/scripts/qa/run-maestro.sh": EMULATORS,
}
EXITS_ONLY = {
    "templates/mobile/mobile/Makefile",
    "templates/mobile/mobile/scripts/qa/android-broker.sh",
    "templates/mobile/mobile/scripts/qa/run-maestro.sh",
}


def tracked(*suffixes: str) -> dict[str, str]:
    listed = run_process(
        ["git", "ls-files", "-z"], cwd=ROOT, check=True, capture_output=True, text=True
    )
    return {
        name: (ROOT / name).read_text()
        for name in listed.stdout.split("\0")
        if name.endswith(suffixes) or Path(name).name.startswith("Makefile")
    }


def code(text: str) -> str:
    return "\n".join(line for line in text.splitlines() if not line.lstrip().startswith("#"))


def starts(text: str) -> list[str]:
    return [thing for thing, call in STARTS.items() if re.search(call, code(text), re.MULTILINE)]


def signals_without_a_trap(text: str) -> list[str]:
    """The stop signals that have no trap of their own ending the script with its status."""
    return [
        name
        for name, status in STOP_SIGNALS.items()
        if not re.search(rf"\btrap (['\"]).*\b{status}\1 {name}\b", code(text))
    ]


class SignalTrapsTest(unittest.TestCase):
    def test_a_script_that_starts_something_ends_itself_on_every_stop_signal(self) -> None:
        found = {
            name: f"starts {', '.join(things)}, no trap on {', '.join(missing)}"
            for name, text in tracked(".sh", ".mk").items()
            if (things := starts(text)) and (missing := signals_without_a_trap(text))
        }
        for name in WITHOUT_STOP_TRAPS:
            with self.subTest(name):
                self.assertTrue(found.pop(name, None), "needs no exception any more")
        self.assertEqual(found, {})

    def test_the_guard_sees_each_way_to_leave_something_behind(self) -> None:
        for line in (
            "work=$(mktemp -d)",
            "docker run -d postgres",
            "docker run --detach postgres",
            "k3d cluster create one",
            "docker compose -p one up --wait",
            "serve >log 2>&1 &",
            "trap clean_up EXIT",
            "trap 'clean_up' INT TERM",
        ):
            with self.subTest(line):
                self.assertTrue(starts(line))
        for line in ("docker run --rm k6", "make a &&", "# mktemp", "trap - EXIT", "a 2>&1"):
            with self.subTest(line):
                self.assertEqual(starts(line), [])

    def test_one_trap_for_several_signals_does_not_count(self) -> None:
        self.assertEqual(
            signals_without_a_trap("trap clean_up EXIT HUP INT TERM\ntrap 'end 129' HUP"),
            ["INT", "TERM"],
        )

    def test_no_script_loses_its_cleanup_to_a_signal_trap_that_only_exits(self) -> None:
        found = {
            name
            for name, text in tracked(".sh", ".yaml", ".yml").items()
            if EXIT_ONLY_TRAP.search(BACKGROUND_SUBSHELL.sub("", text))
        }
        self.assertEqual(found, EXITS_ONLY)


if __name__ == "__main__":
    unittest.main()
