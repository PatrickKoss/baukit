import re
import shutil
import sys
import tempfile
import unittest
from pathlib import Path

from process_runner import run_process
from test_strict_gate_helpers import GATE, PROCESS_RUNNER, ROOT, gate_function

GATE_COUNTS = ROOT / "templates/common/__strict__/scripts/gate_counts.py"
CRITICAL = "e2e/tests/checkout.spec.ts"
REPEATS = 3
FUNCTIONS = (
    "has_token",
    "run_counted_step",
    "use_playwright_report",
    "run_playwright_shard",
    "step_playwright",
    "step_webkit_repeats",
)
# Runs the critical spec, one plain and one @logic test, on the projects that
# templates/web/web/e2e/playwright.config.ts would give it, and logs each project it ran on.
FAKE_PLAYWRIGHT = """
import json, os, sys
from pathlib import Path

names = [word.removeprefix("--project=") for word in sys.argv if word.startswith("--project=")]
flag = "--repeat-each"
repeats = int(sys.argv[sys.argv.index(flag) + 1]) if flag in sys.argv else 1
split = int(os.environ.get("E2E_WEBKIT_REPEAT_EACH") or 1)
critical = os.environ.get("E2E_WEBKIT_CRITICAL_PATHS") if split > 1 else None
tests = []
for name in names:
    webkit = name.startswith(("webkit", "mobile-safari"))
    of_split = name.endswith("-critical")
    if of_split != bool(critical) and webkit:
        continue
    if webkit and not of_split and os.environ.get("E2E_WEBKIT_SKIP"):
        continue
    purposes = ["plain"]
    if not webkit or of_split or os.environ.get("E2E_ALL_PURPOSES"):
        purposes.append("logic")
    runs = split if of_split else repeats
    tests += [(name, purpose) for purpose in purposes for _ in range(runs)]
if "--only-changed=base" in sys.argv:
    tests = []
if "BAUKIT_GATE_SHARD" in os.environ and "--list" not in sys.argv:
    index, total = map(int, os.environ["BAUKIT_GATE_SHARD"].split("/"))
    tests = tests[index - 1 :: total]
if "--list" not in sys.argv:
    with Path("webkit-runs").open("a") as log:
        log.writelines(f"{name.removesuffix('-critical')} {purpose}\\n" for name, purpose in tests)
each = {name: split if name.endswith("-critical") else 1 for name in names}
projects = [{"name": name, "repeatEach": number} for name, number in each.items()]
report = {
    "config": {"rootDir": str(Path("web/e2e/tests").resolve()), "projects": projects},
    "suites": [{"specs": [{"file": "checkout.spec.ts", "tests": [
        {"projectName": name, "status": "expected"} for name, _ in tests]}]}],
    "stats": {"expected": len(tests), "skipped": 0, "unexpected": 0, "flaky": 0},
}
Path(os.environ["PLAYWRIGHT_JSON_OUTPUT_FILE"]).write_text(json.dumps(report))
sys.exit(int(os.environ.get("PLAYWRIGHT_STATUS", "0")))
"""
SCRIPT = (
    """set -eu
gate_mode=${BAUKIT_GATE_MODE:-full}
gate_log_dir=$PWD/${LOG_DIR:-log}
pnpm_package=pnpm
webkit_critical_projects=webkit-desktop-critical,mobile-safari-critical
count() { BAUKIT_GATE_COUNTS=$counts_file python3 scripts/gate_counts.py "$@"; }
critical_paths() { echo "$CRITICAL"; }
manifest_value() {
  case $1 in
    quality.webkit_repeats) echo "$REPEATS" ;;
    quality.webkit_config) echo "${WEBKIT_CONFIG:-}" ;;
  esac
}
corepack() { python3 playwright.py "$@"; }
playwright_test() { corepack "$@"; }
changed_since_base() { :; }
"""
    + "".join(map(gate_function, FUNCTIONS))
    + 'run_counted_step "$1"\n'
)
STEPS = {"BAUKIT_GATE_STEPS": "web-install playwright webkit-repeats"}
IMAGE = {"BAUKIT_PLAYWRIGHT_IMAGE": "1"}
OTHER_HOST = {"LOG_DIR": "other-host"}


class WebkitRepeatsTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        (self.root / "scripts").mkdir()
        shutil.copy(GATE_COUNTS, self.root / "scripts")
        shutil.copy(PROCESS_RUNNER, self.root / "scripts")
        (self.root / "baukit.toml").write_text("")
        (self.root / "playwright.py").write_text(FAKE_PLAYWRIGHT)
        (self.root / "web/e2e/tests").mkdir(parents=True)

    def run_step(self, step, repeats=REPEATS, run="this-run", **env):
        return run_process(
            ["sh", "-c", SCRIPT, "gate", step],
            cwd=self.root,
            capture_output=True,
            text=True,
            check=False,
            env={
                "PATH": "/usr/bin:/bin",
                "PYTHONDONTWRITEBYTECODE": "1",
                "CRITICAL": CRITICAL,
                "REPEATS": str(repeats),
                "BAUKIT_GATE_BASE": "base",
                **STEPS,
                **({"BAUKIT_GATE_RUN_ID": run} if run else {}),
                **env,
            },
        )

    def gate(self, step, **options):
        result = self.run_step(step, **options)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        return result.stdout

    def webkit_runs(self):
        """How often each test of the critical path ran on each WebKit project."""
        runs = (self.root / "webkit-runs").read_text().split("\n")
        return {
            f"{project} {purpose}": runs.count(f"{project} {purpose}")
            for project in ("webkit-desktop", "mobile-safari")
            for purpose in ("plain", "logic")
        }

    def assert_every_test_ran(self, times):
        self.assertEqual(set(self.webkit_runs().values()), {times}, self.webkit_runs())

    def record_from(self, host):
        """Puts the counts of `playwright` where gate_remote.py puts those of another host."""
        (self.root / "log/counts").mkdir(parents=True)
        shutil.copy(self.root / host / "counts/playwright", self.root / "log/counts")

    def test_one_pass_covers_both_steps_on_one_host(self):
        self.gate("playwright")
        self.assertIn(f"12 tests with {REPEATS} repeats", self.gate("webkit-repeats"))
        self.assert_every_test_ran(REPEATS)

    def test_playwright_in_the_image_of_another_host_leaves_the_repeats_to_this_one(self):
        self.gate("playwright", **IMAGE, **OTHER_HOST)
        self.record_from("other-host")
        self.gate("webkit-repeats")
        self.assert_every_test_ran(REPEATS)

    def test_playwright_with_the_repeats_on_another_host_covers_this_one(self):
        self.gate("playwright", **OTHER_HOST)
        self.record_from("other-host")
        self.gate("webkit-repeats")
        self.assert_every_test_ran(REPEATS)

    def test_both_steps_in_the_image_run_the_repeats_once(self):
        for step in ("playwright", "webkit-repeats"):
            self.gate(step, **IMAGE)
        self.assert_every_test_ran(REPEATS)

    def test_no_critical_path_is_no_pass(self):
        self.assertIn(
            "webkit-repeats not tested: quality.critical_paths is empty",
            self.gate("webkit-repeats", CRITICAL=""),
        )

    def test_a_single_repeat_includes_the_logic_tests(self):
        for step in ("playwright", "webkit-repeats"):
            self.gate(step, repeats=1)
        self.assert_every_test_ran(1)

    def test_a_webkit_config_always_runs(self):
        for step in ("playwright", "webkit-repeats"):
            self.gate(step, WEBKIT_CONFIG="e2e/playwright.stack.config.ts")
        self.assert_every_test_ran(REPEATS)

    def test_a_run_limited_to_the_change_does_not_cover_the_repeats(self):
        scope = {"BAUKIT_GATE_MODE": "affected", "BAUKIT_GATE_TOKENS": "web-e2e"}
        for step in ("playwright", "webkit-repeats"):
            self.gate(step, **scope)
        self.assert_every_test_ran(REPEATS)

    def test_an_earlier_run_a_failed_run_and_a_single_step_cover_nothing(self):
        cases = (
            ({"run": "earlier"}, "this-run"),
            ({"PLAYWRIGHT_STATUS": "1"}, "this-run"),
            ({"run": None}, None),
        )
        for playwright, run in cases:
            with self.subTest(playwright=playwright):
                self.run_step("playwright", **playwright)
                before = self.webkit_runs()
                self.gate("webkit-repeats", run=run)
                self.assertEqual(
                    {name: number - before[name] for name, number in self.webkit_runs().items()},
                    dict.fromkeys(before, REPEATS),
                )

    def test_the_records_of_all_shards_together_cover_the_repeats(self):
        records = []
        for shard in ("1/2", "2/2"):
            self.gate("playwright", BAUKIT_GATE_SHARD=shard, **OTHER_HOST)
            records.append((self.root / "other-host/counts/playwright").read_text())
        (self.root / "log/counts").mkdir(parents=True)
        (self.root / "log/counts/playwright").write_text("".join(records))
        self.gate("webkit-repeats")
        self.assert_every_test_ran(REPEATS)


def table_line(name, after=None):
    """The step's line in the shipped step table, with another `after` when one is given."""
    table = re.sub(r"\{%.*?%\}", "", GATE.read_text())
    fields = re.search(rf"^{name} \S+ \S+ (?:selected|always) \S+$", table, re.M).group().split()
    return " ".join([*fields[:2], after or fields[2], *fields[3:]])


GATE_RUN = """if [ "$1" = --list-steps ]; then
  cat step-table
  exit 0
fi
if [ "$2" = playwright ] && [ -f playwright-uses-the-image ]; then
  export BAUKIT_PLAYWRIGHT_IMAGE=1
fi
set -- "$2"
"""
SPEC = f"web/{CRITICAL}"


class CachedWebkitRepeatsTests(unittest.TestCase):
    """Runs the real gate.py with its result cache over the shipped table lines of both steps."""

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name) / "repo"
        (self.root / "scripts").mkdir(parents=True)
        for module in GATE_COUNTS.parent.glob("gate*.py"):
            if not module.name.endswith(".test.py"):
                shutil.copy(module, self.root / "scripts")
        shutil.copy(PROCESS_RUNNER, self.root / "scripts")
        self.set_repeats(REPEATS)
        self.write("playwright.py", FAKE_PLAYWRIGHT)
        self.write("steps.sh", GATE_RUN + SCRIPT)
        table = [table_line("playwright", after="-"), table_line("webkit-repeats")]
        self.write("step-table", "\n".join(table) + "\n")
        self.write(".gitignore", "log/\nwebkit-runs\nplaywright-uses-the-image\n")
        self.write(SPEC, "first\n")
        self.write("web/e2e/playwright.config.ts", "")
        self.git("init", "-q")
        self.commit()

    def write(self, name, text):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def set_repeats(self, repeats):
        self.repeats = repeats
        affected = '[quality.affected]\n"web/e2e/**" = ["web-e2e"]\n"docs/**" = []\n'
        self.write("baukit.toml", f"[quality]\nwebkit_repeats = {repeats}\n{affected}")

    def git(self, *arguments):
        identity = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"]
        run_process(["git", *identity, *arguments], cwd=self.root, check=True, capture_output=True)

    def commit(self):
        self.git("add", "-A")
        self.git("commit", "-q", "--allow-empty", "-m", "change")

    def gate(self, *arguments):
        """Runs the gate and returns how often each critical test ran on WebKit in that run."""
        runs = self.root / "webkit-runs"
        runs.unlink(missing_ok=True)
        command = ["scripts/gate.py", "run", "--script", "sh steps.sh", "--settings", "baukit.toml"]
        result = run_process(
            [sys.executable, *command, "--log-dir", "log", *arguments],
            cwd=self.root,
            capture_output=True,
            text=True,
            check=False,
            env={
                "PATH": "/usr/bin:/bin",
                "HOME": str(self.root.parent),
                "PYTHONDONTWRITEBYTECODE": "1",
                "CRITICAL": CRITICAL,
                "REPEATS": str(self.repeats),
                "BAUKIT_GATE_ADMISSION": "off",
                "BAUKIT_GATE_CORES": "2",
                "BAUKIT_GATE_DISK_FLOOR_GB": "0",
            },
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.output = result.stdout
        ran = runs.read_text().splitlines() if runs.exists() else []
        return [
            ran.count(f"{project} {purpose}")
            for project in ("webkit-desktop", "mobile-safari")
            for purpose in ("plain", "logic")
        ]

    def cached(self):
        plan = self.gate("--plan") and self.output
        return set(re.findall(r"web/(\S+) \([^\n]*cached, passed", plan))

    def test_an_unchanged_tree_runs_no_browser_again(self):
        for repeats in (1, REPEATS):
            with self.subTest(repeats=repeats):
                self.set_repeats(repeats)
                self.commit()
                self.assertEqual(self.gate(), [repeats] * 4)
                self.assertEqual(self.gate(), [0] * 4)

    def test_a_changed_critical_spec_runs_on_webkit_again(self):
        for repeats in (1, REPEATS):
            with self.subTest(repeats=repeats):
                self.set_repeats(repeats)
                self.commit()
                self.gate()
                self.write(SPEC, f"changed for {repeats}\n")
                self.commit()
                self.assertEqual(self.gate(), [repeats] * 4)

    def test_a_changed_spec_runs_here_when_playwright_moves_to_an_image_host(self):
        self.gate()
        self.write("playwright-uses-the-image", "")
        self.write(SPEC, "changed\n")
        self.commit()
        self.assertEqual(self.gate(), [REPEATS] * 4)

    def test_a_pass_through_playwright_counts_only_with_the_pass_that_ran_the_tests(self):
        self.gate()
        self.assertEqual(self.cached(), {"playwright", "webkit-repeats"})
        self.assertEqual(self.gate("--only", "webkit-repeats"), [0] * 4)
        for entry in (self.root.parent / ".cache/baukit/gate-results").rglob("playwright-*.json"):
            entry.unlink()
        self.write("playwright-uses-the-image", "")
        self.assertEqual(self.cached(), set())
        self.assertEqual(self.gate(), [REPEATS] * 4)
        self.assertEqual(self.cached(), {"playwright", "webkit-repeats"})

    def test_an_unrelated_change_keeps_both_passes(self):
        self.gate()
        self.write("docs/a.md", "text\n")
        self.commit()
        self.assertEqual(self.gate(), [0] * 4)


if __name__ == "__main__":
    unittest.main()
