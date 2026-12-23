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
CONTAINER = "its trap and its background process are in the container, which ends with docker run"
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
    "templates/mobile/mobile/scripts/qa/android-env.sh": "android-broker.sh, sourced, has them",
    "templates/web/web/scripts/playwright-image.sh": CONTAINER,
}
FUNCTION = re.MULTILINE | re.DOTALL
IGNORES_STOP_SIGNALS = re.compile(
    r"\s*(?:local status=(?:\$\?|\"\$1\").*\n\s*)?trap '' HUP INT TERM[;\n]"
)
CLIENT = re.compile(r"^\s*(?:if )?(?:! )?(?:docker|k3d|helm|kubectl|flux)\b", re.MULTILINE)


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


def loses_its_cleanup(text: str) -> bool:
    """Whether a signal trap that only exits belongs to a script that leaves something behind."""
    own = BACKGROUND_SUBSHELL.sub("", text)
    return bool(EXIT_ONLY_TRAP.search(own) and starts(EXIT_ONLY_TRAP.sub("", own)))


def signals_without_a_trap(text: str) -> list[str]:
    """The stop signals that have no trap of their own ending the script with its status."""
    return [
        name
        for name, status in STOP_SIGNALS.items()
        if not re.search(rf"\btrap (['\"]).*\b{status}\1 {name}\b", code(text))
    ]


def interruptible_cleanups(text: str) -> list[str]:
    """The EXIT traps whose cleanup a further stop signal can cut off.

    A shell loses the command that a second signal ends, and bash 3.2 does not run the trap again
    for the same signal. So a cleanup ignores the signals first. The clients of docker, k3d and
    Kubernetes stop at a signal that their parent ignores, so they need a session of their own.
    """
    found = []
    for quoted, bare in re.findall(r"\btrap (?:'(.+?)'|(\w+)) EXIT\b", code(text)):
        handler = quoted or bare
        name = handler.split()[0]
        function = re.search(rf"^( *|\t+){name}\(\) \{{(.*?)(?:^\1\}}|\}}; \\)", text, FUNCTION)
        body = function[2] if function else ""
        if not IGNORES_STOP_SIGNALS.match(body) or CLIENT.search(body):
            found.append(handler)
    return found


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

    def test_a_further_signal_does_not_cut_off_a_cleanup(self) -> None:
        found = {
            name: cleanups
            for name, text in tracked(".sh", ".mk").items()
            if not signals_without_a_trap(text) and (cleanups := interruptible_cleanups(text))
        }
        self.assertEqual(found, {})

    def test_the_guard_sees_a_cleanup_that_a_signal_can_cut_off(self) -> None:
        ignores = "trap '' HUP INT TERM"
        for body, safe in (
            (f"{ignores}\n  rm -rf work", True),
            (f"{ignores}\n  in_own_session docker rm -f one", True),
            (f"rm -rf work\n  {ignores}", False),
            (f"{ignores}\n  docker rm -f one", False),
        ):
            with self.subTest(body):
                text = f"clean_up() {{\n  {body}\n}}\ntrap clean_up EXIT\n"
                self.assertEqual(interruptible_cleanups(text), [] if safe else ["clean_up"])

    def test_no_script_loses_its_cleanup_to_a_signal_trap_that_only_exits(self) -> None:
        found = {
            name
            for name, text in tracked(".sh", ".yaml", ".yml").items()
            if loses_its_cleanup(text)
        }
        self.assertEqual(found, set())

    def test_the_guard_sees_a_signal_trap_that_only_exits_where_something_stays(self) -> None:
        exits = "trap 'exit 130' INT\ntrap 'exit 143' TERM\n"
        for line in ("trap clean_up EXIT", "work=$(mktemp -d)", "docker run -d postgres"):
            with self.subTest(line):
                self.assertTrue(loses_its_cleanup(f"{line}\n{exits}"))
        self.assertFalse(loses_its_cleanup(f"{exits}docker run --rm k6\n"))


if __name__ == "__main__":
    unittest.main()
