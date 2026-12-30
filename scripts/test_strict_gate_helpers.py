import contextlib
import os
import re
import shutil
import signal
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

from process_runner import run_process, start_process

ROOT = Path(__file__).resolve().parents[1]
GATE = ROOT / "templates/common/__strict__/scripts/quality-gate.sh"
PROCESS_RUNNER = ROOT / "templates/common/scripts/process_runner.py"
FAKE_GIT = """#!/bin/sh
[ "$1" != ls-remote ] || { echo "fatal: unable to list the remote" >&2; exit 128; }
[ -z "${GIT_HANGS:-}" ] || { echo "cloning" >&2; exec sleep 60; }
printf '%s\\n' "$*" >> "$GIT_LOG"
for target; do :; done
[ ! -e "$target" ] || { echo "fatal: $target already exists" >&2; exit 128; }
mkdir -p "$target"
if [ "$(wc -l < "$GIT_LOG")" -le "${GIT_FAILURES:-0}" ]; then
  echo "fatal: unable to access the remote" >&2
  exit 128
fi
mkdir "$target/cli"
"""
FAKE_UV = '#!/bin/sh\nprintf \'%s\\n\' "$*" > "$UV_ARGS"\n'


# The gate's counting functions without a report, for a step body that runs on its own.
COUNT_STUBS = 'count() { :; }\ncounted() { "$@"; }\n'


def gate_function(name):
    match = re.search(rf"^{name}\(\) [{{(]\n.*?^[)}}]\n", GATE.read_text(), re.M | re.S)
    assert match, f"{name} is missing from the strict gate"
    return match.group(0)


def deploy_values_python():
    return gate_function("deploy_values_python")


class DeployValuesPythonTests(unittest.TestCase):
    def uv_args(self, *product_files):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for name in product_files:
                (root / name).write_text("")
            bin_dir = root / "bin"
            bin_dir.mkdir()
            (bin_dir / "uv").write_text(FAKE_UV)
            (bin_dir / "uv").chmod(0o755)
            args_file = root / "args"
            result = run_process(
                [
                    "sh",
                    "-c",
                    COUNT_STUBS + deploy_values_python() + "deploy_values_python check.py . chart",
                ],
                capture_output=True,
                text=True,
                check=False,
                cwd=root,
                env={"PATH": f"{bin_dir}:/usr/bin:/bin", "UV_ARGS": str(args_file)},
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            return args_file.read_text().split()

    def test_a_locked_uv_project_runs_its_own_environment(self):
        self.assertEqual(
            self.uv_args("pyproject.toml", "uv.lock"),
            ["run", "--locked", "--project", ".", "python3", "check.py", ".", "chart"],
        )

    def test_a_product_without_a_uv_lock_gets_a_pinned_pyyaml(self):
        for files in ((), ("pyproject.toml",)):
            self.assertEqual(
                self.uv_args(*files),
                [
                    "run",
                    "--no-project",
                    "--with",
                    "PyYAML==6.0.3",
                    "python3",
                    "check.py",
                    ".",
                    "chart",
                ],
                files,
            )


class RequireNodeModulesTests(unittest.TestCase):
    def check(self, installed):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "web").mkdir()
            if installed:
                (root / "web/node_modules").mkdir()
            return run_process(
                [
                    "sh",
                    "-c",
                    gate_function("require_node_modules") + "require_node_modules web web-install",
                ],
                capture_output=True,
                text=True,
                check=False,
                cwd=root,
            )

    def test_installed_modules_pass(self):
        self.assertEqual(self.check(installed=True).returncode, 0)

    def test_missing_modules_name_the_install_step(self):
        result = self.check(installed=False)
        self.assertEqual(result.returncode, 1)
        self.assertIn("web/node_modules is missing", result.stderr)
        self.assertIn("--step web-install", result.stderr)


FAKE_INSTALLER = """#!/bin/sh
echo "install $*" >> "$TOOL_LOG"
mkdir -p "$BAUKIT_TOOLS_DIR/bin"
cat > "$BAUKIT_TOOLS_DIR/bin/ktlint" <<'TOOL'
#!/bin/sh
echo "ktlint $*" >> "$TOOL_LOG"
exit "${KTLINT_STATUS:-0}"
TOOL
chmod +x "$BAUKIT_TOOLS_DIR/bin/ktlint"
"""
FAKE_JAVA = '#!/bin/sh\necho "java $*" >> "$TOOL_LOG"; exit "${DETEKT_STATUS:-0}"\n'
OWN_KOTLIN = "mobile/modules/guard/android/Guard.kt"

FAKE_BUILD = """#!/bin/sh
echo "build $BAUKIT_QA_UNIT_TEST_MODULES" >> "$TOOL_LOG"
[ -z "${BUILD_STATUS:-}" ] || exit "$BUILD_STATUS"
for module in $REPORTED_MODULES; do
  reports=mobile/$module/android/build/test-results/testDebugUnitTest
  mkdir -p "$reports"
  echo "<testsuite>$REPORTED_TESTS</testsuite>" > "$reports/TEST-a.xml"
done
"""
GUARD_TEST = "mobile/modules/guard/android/src/test/java/guard/GuardTest.kt"
CLOCK_TEST = "mobile/modules/clock/android/src/test/java/clock/ClockTest.java"


class NativeUnitTests(unittest.TestCase):
    def run_step(self, *files, reported="", tests="<testcase/>", **settings):
        """The step's result, the scripts it called and the counts that it left."""
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        root = Path(temporary.name)
        texts = {
            "mobile/scripts/qa/android-sdk.sh": 'echo sdk >> "$TOOL_LOG"\n',
            "mobile/scripts/qa/build-android.sh": FAKE_BUILD,
            "baukit.toml": "",
            **dict.fromkeys(files, ""),
        }
        for name, text in texts.items():
            (root / name).parent.mkdir(parents=True, exist_ok=True)
            (root / name).write_text(text)
        run_process(["git", "init", "--quiet"], cwd=root, check=True)
        counts = GATE.parent / "gate_counts.py"
        script = (
            f'set -eu\nworkers=2\ncount() {{ python3 "{counts}" "$@"; }}\n'
            + gate_function("module_test_files")
            + gate_function("step_native_unit")
            + "step_native_unit\ncount finish native-unit baukit.toml"
        )
        log = root / "tools.log"
        result = run_process(
            ["sh", "-c", script],
            capture_output=True,
            text=True,
            check=False,
            cwd=root,
            env={
                "PATH": "/usr/bin:/bin",
                "PYTHONPATH": str(ROOT / "templates/common/scripts"),
                "PYTHONDONTWRITEBYTECODE": "1",
                "BAUKIT_GATE_COUNTS": str(root / "counts"),
                "TOOL_LOG": str(log),
                "REPORTED_MODULES": reported,
                "REPORTED_TESTS": tests,
                **settings,
            },
        )
        return result, log.read_text().splitlines() if log.exists() else []

    def test_a_product_without_module_tests_starts_no_build(self):
        result, calls = self.run_step(OWN_KOTLIN, "mobile/android/app/src/test/AppTest.kt")
        self.assertEqual((result.returncode, calls), (0, []), result.stderr)
        self.assertIn("no module under mobile/modules has Android unit tests", result.stdout)

    def test_only_modules_with_tests_are_built_and_each_is_counted(self):
        result, calls = self.run_step(
            GUARD_TEST,
            CLOCK_TEST,
            "mobile/modules/plain/android/src/main/Plain.kt",
            reported="modules/clock modules/guard",
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(calls, ["sdk", "build modules/clock modules/guard"])
        self.assertIn("1 tests of modules/clock; 1 tests of modules/guard", result.stdout)

    def test_a_module_whose_tests_did_not_run_fails(self):
        for tests, reported in (
            ("<testcase/>", "modules/clock"),
            ("", "modules/clock modules/guard"),
            ("<testcase><skipped/></testcase>", "modules/clock modules/guard"),
        ):
            with self.subTest(tests=tests, reported=reported):
                result, _ = self.run_step(GUARD_TEST, CLOCK_TEST, tests=tests, reported=reported)
                self.assertEqual(result.returncode, 1, result.stdout)
                self.assertIn("modules/guard", result.stderr)

    def test_a_report_of_an_earlier_run_does_not_count(self):
        report = "mobile/modules/guard/android/build/test-results/testDebugUnitTest/TEST-old.xml"
        result, _ = self.run_step(GUARD_TEST, report)
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn("cannot count", result.stderr)

    def test_a_failed_test_fails_the_step(self):
        result, _ = self.run_step(GUARD_TEST, reported="modules/guard", BUILD_STATUS="1")
        self.assertEqual(result.returncode, 1, result.stdout)


class NativeLintTests(unittest.TestCase):
    def run_step(self, *files, **statuses):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        root = Path(temporary.name)
        for name in (*files, "product.md"):
            (root / name).parent.mkdir(parents=True, exist_ok=True)
            (root / name).write_text("")
        for name, body in (
            ("baukit/scripts/install-deploy-tools.sh", FAKE_INSTALLER),
            ("bin/java", FAKE_JAVA),
        ):
            (root / name).parent.mkdir(parents=True, exist_ok=True)
            (root / name).write_text(body)
            (root / name).chmod(0o755)
        run_process(["git", "init", "--quiet"], cwd=root, check=True)
        script = (
            "set -eu\nuse_baukit_root() { baukit_root=$PWD/baukit; }\n"
            + COUNT_STUBS
            + gate_function("kotlin_files")
            + gate_function("step_native_lint")
            + "step_native_lint"
        )
        log = root / "tools.log"
        result = run_process(
            ["sh", "-c", script],
            capture_output=True,
            text=True,
            check=False,
            cwd=root,
            env={
                "PATH": f"{root}/bin:/usr/bin:/bin",
                "TOOL_LOG": str(log),
                "BAUKIT_TOOLS_DIR": str(root / "tools"),
                **statuses,
            },
        )
        return result, log.read_text().splitlines() if log.exists() else []

    def test_a_product_without_own_kotlin_runs_no_tool(self):
        result, calls = self.run_step("mobile/android/app/MainActivity.kt")
        self.assertEqual((result.returncode, calls), (0, []), result.stderr)
        self.assertIn("no Kotlin sources", result.stdout)

    def test_both_tools_check_only_own_kotlin(self):
        result, calls = self.run_step(
            OWN_KOTLIN, "mobile/android/app/MainActivity.kt", "tools/build.gradle.kts"
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        install, ktlint, detekt = calls
        self.assertEqual(install, "install --only ktlint,detekt")
        self.assertEqual(ktlint, f"ktlint --relative {OWN_KOTLIN} tools/build.gradle.kts")
        self.assertTrue(detekt.endswith(f"--input {OWN_KOTLIN},tools/build.gradle.kts"), detekt)

    def test_a_finding_of_either_tool_fails_after_both_ran(self):
        for statuses in ({"KTLINT_STATUS": "1"}, {"DETEKT_STATUS": "2"}):
            with self.subTest(statuses=statuses):
                result, calls = self.run_step(OWN_KOTLIN, **statuses)
                self.assertEqual(result.returncode, 1, result.stderr)
                self.assertEqual(len(calls), 3)


RECORDED_SLEEP = 'sleep() { echo "$1" >> "$SLEEP_LOG"; }\n'


def clone_waits():
    match = re.search(r"^baukit_clone_waits=.*\n", GATE.read_text(), re.M)
    assert match, "the strict gate does not say how long it waits between clones"
    return match.group(0)


def cleanup_and_traps():
    """The part of the gate that removes what a stopped run leaves, as rendered with a backend."""
    source = GATE.read_text()
    start = source.index("temporary_paths=\n")
    end = source.index("trap 'clean_up_and_exit 143' TERM\n")
    return re.sub(r"{%.*?%}", "", source[start:end]) + "trap 'clean_up_and_exit 143' TERM\n"


def cached_checkout_script(remote="https://example.invalid/baukit.git", sleep=RECORDED_SLEEP):
    return (
        "set -eu\n"
        + cleanup_and_traps()
        + f"baukit_remote={remote}\n"
        + clone_waits()
        + sleep
        + gate_function("try_baukit_clone")
        + gate_function("baukit_tag_is_missing")
        + gate_function("stop_at_missing_tag")
        + gate_function("clone_baukit_tag")
        + gate_function("move_into_place")
        + gate_function("cached_baukit_checkout")
        + "cached_baukit_checkout v1.2.3 || exit 1\n"
        + "printf '%s\\n' \"$baukit_root\"\n"
    )


def without_cache_lookup(script):
    lookup = '  if [ ! -d "$checkout_dir" ]; then\n    mkdir'
    assert lookup in script
    return script.replace(lookup, "  if true; then\n    mkdir", 1)


class CachedBaukitCheckoutTests(unittest.TestCase):
    def environment(self, root, git_failures=0):
        bin_dir = root / "bin"
        bin_dir.mkdir()
        (bin_dir / "git").write_text(FAKE_GIT)
        (bin_dir / "git").chmod(0o755)
        return {
            "PATH": f"{bin_dir}:/usr/bin:/bin",
            "XDG_CACHE_HOME": str(root / "cache"),
            "GIT_LOG": str(root / "git.log"),
            "GIT_FAILURES": str(git_failures),
            "SLEEP_LOG": str(root / "sleep.log"),
        }

    def run_checkout(self, root, git_failures=0, script=None):
        return run_process(
            ["sh", "-c", script or cached_checkout_script()],
            capture_output=True,
            text=True,
            check=False,
            cwd=root,
            env=self.environment(root, git_failures),
        )

    def git_calls(self, root):
        log = root / "git.log"
        return log.read_text().splitlines() if log.exists() else []

    def waits(self, root):
        return [int(seconds) for seconds in (root / "sleep.log").read_text().split()]

    def test_an_existing_checkout_is_reused_without_git(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            checkout = root / "cache/baukit/checkouts/v1.2.3"
            checkout.mkdir(parents=True)
            result = self.run_checkout(root)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout.strip(), str(checkout))
            self.assertEqual(self.git_calls(root), [])

    def test_a_missing_checkout_is_cloned_beside_the_target_and_moved_in(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            checkouts = root / "cache/baukit/checkouts"
            result = self.run_checkout(root)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout.strip(), str(checkouts / "v1.2.3"))
            self.assertTrue((checkouts / "v1.2.3/cli").is_dir())
            self.assertEqual([path.name for path in checkouts.iterdir()], ["v1.2.3"])
            [call] = self.git_calls(root)
            self.assertIn("--branch v1.2.3 --depth 1 https://example.invalid/baukit.git", call)
            self.assertIn(str(checkouts / "v1.2.3.tmp."), call)

    def test_a_checkout_that_appeared_meanwhile_wins_over_the_staged_clone(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            checkouts = root / "cache/baukit/checkouts"
            (checkouts / "v1.2.3").mkdir(parents=True)
            (checkouts / "v1.2.3/marker").write_text("")
            result = self.run_checkout(root, script=without_cache_lookup(cached_checkout_script()))
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertTrue((checkouts / "v1.2.3/marker").exists())
            self.assertFalse((checkouts / "v1.2.3/checkout").exists())
            self.assertEqual([path.name for path in checkouts.iterdir()], ["v1.2.3"])

    def test_a_remote_that_comes_back_before_the_last_try_is_cloned(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            checkout = root / "cache/baukit/checkouts/v1.2.3"
            result = self.run_checkout(root, git_failures=4)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout.strip(), str(checkout))
            self.assertTrue((checkout / "cli").is_dir())
            self.assertEqual(len(self.git_calls(root)), 5)
            waits = self.waits(root)
            self.assertEqual(waits, sorted(set(waits)))
            self.assertAlmostEqual(sum(waits), 60, delta=10)

    def test_an_unreachable_remote_is_named_after_five_tries(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            result = self.run_checkout(root, git_failures=5)
            self.assertEqual(result.returncode, 1)
            self.assertEqual(len(self.git_calls(root)), 5)
            self.assertEqual(result.stderr.count("fatal: unable to access the remote"), 5)
            self.assertIn(
                "baukit remote https://example.invalid/baukit.git was unreachable", result.stderr
            )
            self.assertIn(str(root / "cache/baukit/checkouts/v1.2.3"), result.stderr)
            self.assertEqual(list((root / "cache/baukit/checkouts").iterdir()), [])

    def test_a_tag_that_the_remote_does_not_have_fails_at_once_and_is_named(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            remote = root / "remote"
            git = ["git", "-c", "user.name=test", "-c", "user.email=test@example.invalid"]
            run_process([*git, "init", "--quiet", str(remote)], check=True)
            for command in (["commit", "--quiet", "--allow-empty", "-m", "a"], ["tag", "v1.2.30"]):
                run_process([*git, "-C", str(remote), *command], check=True)
            environment = self.environment(root)
            (root / "bin/git").unlink()
            result = run_process(
                ["sh", "-c", cached_checkout_script(f"file://{remote}")],
                capture_output=True,
                text=True,
                check=False,
                cwd=root,
                env=environment,
            )
            self.assertEqual(result.returncode, 1)
            self.assertIn(f"file://{remote} has no tag v1.2.3.", result.stderr)
            self.assertNotIn("unreachable", result.stderr)
            self.assertFalse((root / "sleep.log").exists())
            self.assertEqual(list((root / "cache/baukit/checkouts").iterdir()), [])

    def stop_checkout(self, root, number, ready, **options):
        environment = self.environment(root, git_failures=5) | options
        script = cached_checkout_script(sleep="")
        with start_process(
            ["sh", "-c", script],
            stderr=subprocess.PIPE,
            text=True,
            cwd=root,
            env=environment,
            start_new_session=True,
        ) as gate:
            try:
                while ready not in (line := gate.stderr.readline()):
                    self.assertTrue(line, "the gate ended before it waited")
                time.sleep(0.2)
                os.kill(gate.pid, number)
                status = gate.wait(timeout=2)
                with self.assertRaises(ProcessLookupError):
                    os.killpg(gate.pid, 0)
                return status
            finally:
                with contextlib.suppress(ProcessLookupError):
                    os.killpg(gate.pid, signal.SIGKILL)

    def test_a_stopped_gate_ends_at_once_and_removes_only_its_own_folder(self):
        for number in (signal.SIGHUP, signal.SIGINT, signal.SIGTERM):
            for ready, options in (("trying again in", {}), ("cloning", {"GIT_HANGS": "1"})):
                with (
                    self.subTest(number=number, ready=ready),
                    tempfile.TemporaryDirectory() as directory,
                ):
                    root = Path(directory)
                    other_run = root / "cache/baukit/checkouts/v1.2.3.tmp.other"
                    other_run.mkdir(parents=True)
                    status = self.stop_checkout(root, number, ready, **options)
                    self.assertEqual(status, 128 + number)
                    self.assertEqual(list(other_run.parent.iterdir()), [other_run])


RUN_BAUKIT_CLI_SCRIPT = (
    "baukit_root=/cache/baukit\n"
    + gate_function("run_baukit_cli").replace("{{ context.template_version }}", "1.2.3")
    + 'run_baukit_cli "$@"'
)
# Builds a CLI that prints the CLI_NAME of its build, its arguments and its environment. BUILD_GATE
# holds a build open until the test removes that file.
FAKE_CARGO = """#!/bin/sh
[ -z "${CARGO_FAILS:-}" ] || { echo "error: broken" >&2; exit 101; }
printf '%s\\n' "$*" >> "$CARGO_LOG"
env | grep WRAPPER | sort > "$CARGO_LOG.wrappers"
while [ $# -gt 0 ]; do
  [ "$1" != --target-dir ] || target=$2
  shift
done
mkdir -p "$target/debug"
binary=$target/debug/baukit
while [ -n "${BUILD_GATE:-}" ] && [ -e "$BUILD_GATE" ]; do sleep 0.02; done
cat > "$binary" <<CLI
#!/bin/sh
echo cli $CLI_NAME
printf '%s\\\\n' "\\$@"
env
echo processes \\$\\$ \\$PPID
\\${CLI_RUNS:-}
exit "\\${CLI_STATUS:-0}"
CLI
chmod +x "$binary"
echo '{"reason":"compiler-artifact","executable":null}'
printf '{"reason":"compiler-artifact","executable":"%s"}\\n' "$binary"
"""


class RunBaukitCliTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name).resolve()
        (self.root / "bin").mkdir()
        (self.root / "bin/cargo").write_text(FAKE_CARGO)
        (self.root / "bin/cargo").chmod(0o755)
        (self.root / "scripts").mkdir()
        shutil.copy(GATE.parent / "baukit_cli.py", self.root / "scripts")
        shutil.copy(PROCESS_RUNNER, self.root / "scripts")
        self.cargo_log = self.root / "cargo.log"

    def options(self, name="own", **extra_env):
        return {
            "stdout": subprocess.PIPE,
            "stderr": subprocess.PIPE,
            "text": True,
            "cwd": self.root,
            "env": {
                "PATH": f"{self.root / 'bin'}:/usr/bin:/bin",
                "HOME": str(self.root / "home"),
                "PYTHONDONTWRITEBYTECODE": "1",
                "CARGO_LOG": str(self.cargo_log),
                "CLI_NAME": name,
                **extra_env,
            },
        }

    def command(self, *arguments):
        return ["sh", "-c", RUN_BAUKIT_CLI_SCRIPT, "gate", *arguments]

    def run_cli(self, *arguments, **extra_env):
        result = run_process(self.command(*arguments), **self.options(**extra_env))
        self.assertEqual(result.returncode, 0, result.stderr)
        return result.stdout.splitlines()

    def test_the_build_lands_in_the_shared_versioned_cache_directory(self):
        self.run_cli("doctor")
        target = self.root / "home/.cache/baukit/cli-target/v1.2.3"
        self.assertIn(f"--target-dir {target} ", self.cargo_log.read_text())

    def test_the_variables_move_the_cli_target_directory(self):
        xdg, own = self.root / "xdg", self.root / "own"
        self.run_cli("doctor", XDG_CACHE_HOME=str(xdg))
        self.assertTrue((xdg / "baukit/cli-target/v1.2.3/debug/baukit").exists())
        self.run_cli("doctor", XDG_CACHE_HOME=str(xdg), BAUKIT_CLI_TARGET_DIR=str(own))
        self.assertTrue((own / "debug/baukit").exists())

    def test_the_cli_gets_the_arguments_and_the_target_directory_of_the_caller(self):
        output = self.run_cli("models", "verify", "two words")
        self.assertEqual(output[:4], ["cli own", "models", "verify", "two words"])
        self.assertFalse([line for line in output if line.startswith("CARGO_TARGET_DIR=")])
        output = self.run_cli("models", CARGO_TARGET_DIR="/caller/target")
        self.assertIn("CARGO_TARGET_DIR=/caller/target", output)

    def test_the_build_uses_no_compiler_wrapper_and_the_cli_keeps_the_one_of_the_caller(self):
        names = [
            "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER",
            "CARGO_BUILD_RUSTC_WRAPPER",
            "RUSTC_WORKSPACE_WRAPPER",
            "RUSTC_WRAPPER",
        ]
        for wrappers in ({}, dict.fromkeys(names, "/opt/bin/cache")):
            with self.subTest(wrappers=wrappers):
                output = self.run_cli("check", **wrappers)
                built_with = Path(f"{self.cargo_log}.wrappers").read_text().splitlines()
                self.assertEqual(built_with, [f"{name}=" for name in names])
                self.assertEqual(
                    sorted(line for line in output if "WRAPPER=" in line),
                    [f"{name}={value}" for name, value in wrappers.items()],
                )

    def test_the_status_of_the_cli_is_the_status_of_the_call(self):
        result = run_process(self.command("check"), **self.options(CLI_STATUS="7"))
        self.assertEqual(result.returncode, 7)

    def test_a_failed_build_starts_nothing_and_keeps_the_status_of_cargo(self):
        self.run_cli("doctor")
        result = run_process(self.command("doctor"), **self.options(CARGO_FAILS="1"))
        self.assertEqual(result.returncode, 101)
        self.assertEqual(result.stdout, "")
        self.assertIn("error: broken", result.stderr)

    def test_a_gate_builds_only_after_the_gate_before_it_started_its_binary(self):
        gates = {name: self.root / f"building-{name}" for name in ("first", "second")}
        for gate in gates.values():
            gate.touch()

        def start(name):
            options = self.options(name, BUILD_GATE=str(gates[name]))
            return start_process(self.command("doctor"), **options)

        def finish(name, process):
            gates[name].unlink()
            return process.communicate(timeout=30)[0].splitlines()[0]

        with start("first") as first:
            while not self.cargo_log.exists():
                time.sleep(0.02)
            with start("second") as second:
                self.assertIn(
                    f"waiting for {self.root}/home/.cache/baukit/cli-target/v1.2.3/baukit-cli.lock",
                    second.stderr.readline(),
                )
                self.assertEqual(len(self.cargo_log.read_text().splitlines()), 1)
                self.assertEqual(finish("first", first), "cli first")
                self.assertEqual(finish("second", second), "cli second")

    def finish_or_kill(self, process):
        try:
            return process.communicate(timeout=30)
        except subprocess.TimeoutExpired:
            os.killpg(process.pid, signal.SIGKILL)
            raise

    def test_the_cli_replaces_the_process_the_gate_started(self):
        script = RUN_BAUKIT_CLI_SCRIPT + "\nexit $?"
        with start_process(
            ["sh", "-c", script, "gate", "dev"],
            **self.options(CLI_RUNS="exec sleep 60"),
            start_new_session=True,
        ) as gate:
            line = gate.stdout.readline()
            while not line.startswith("processes "):
                line = gate.stdout.readline()
            cli, parent = map(int, line.split()[1:])
            os.kill(cli, signal.SIGTERM)
            self.finish_or_kill(gate)
        self.assertEqual(parent, gate.pid)
        self.assertEqual(gate.returncode, 128 + signal.SIGTERM)

    def test_a_running_cli_holds_no_lock(self):
        nested = self.root / "nested.sh"
        nested.write_text(
            f"unset CLI_RUNS\nCLI_NAME=inner\nset -- doctor\n{RUN_BAUKIT_CLI_SCRIPT}\n"
        )
        with start_process(
            self.command("check"),
            **self.options("outer", CLI_RUNS=f"sh {nested}"),
            start_new_session=True,
        ) as gate:
            output, errors = self.finish_or_kill(gate)
        self.assertEqual(gate.returncode, 0, errors)
        started = [line for line in output.splitlines() if line.startswith("cli ")]
        self.assertEqual(started, ["cli outer", "cli inner"])
        self.assertEqual(errors, "")


OPENAPI_STEP_SCRIPT = (
    COUNT_STUBS
    + "has_git_history=false temporary_paths=\n"
    + 'manifest_value() { [ "$1" = openapi.consumers ] && echo client.ts || echo "$2"; }\n'
    + gate_function("step_openapi")
    + "set -e\nstep_openapi"
)


class OpenapiStepTests(unittest.TestCase):
    def test_the_step_leaves_the_schema_to_the_rust_tests_and_compiles_nothing(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            bin_dir = root / "bin"
            bin_dir.mkdir()
            (bin_dir / "cargo").write_text('#!/bin/sh\necho "$*" >> cargo-calls\n')
            (bin_dir / "cargo").chmod(0o755)
            (root / "client.ts").write_text("client")
            (root / "scripts").mkdir()
            (root / "scripts/openapi-client.sh").write_text("touch client-generated\n")
            result = run_process(
                ["sh", "-c", OPENAPI_STEP_SCRIPT],
                capture_output=True,
                text=True,
                check=False,
                cwd=root,
                env={"PATH": f"{bin_dir}:/usr/bin:/bin"},
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertTrue((root / "client-generated").exists())
            self.assertFalse((root / "cargo-calls").exists())


class StepDispatchTests(unittest.TestCase):
    def test_only_goes_to_the_gate_runner(self):
        self.assertRegex(
            GATE.read_text(), r'\n  "" \| [^)]*--only[^)]*\)\n    exec python3 scripts/gate.py run '
        )

    def test_step_by_hand_points_at_only_and_stays_quiet_under_the_gate_and_ci(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        scripts = Path(directory.name) / "scripts"
        scripts.mkdir()
        shutil.copy(GATE.parent / "gate_main_branch.py", scripts)
        shutil.copy(PROCESS_RUNNER, scripts)
        for exported, noted in (("", True), ("BAUKIT_GATE_RUN_ID=run", False), ("CI=true", False)):
            with self.subTest(exported=exported):
                script = "unset BAUKIT_GATE_RUN_ID CI\n"
                script += f"export {exported}\n" if exported else ""
                script += gate_function("uncached_step_note") + "uncached_step_note web-unit\n"
                result = run_process(
                    ["sh", "-c", script],
                    capture_output=True,
                    text=True,
                    check=True,
                    cwd=directory.name,
                )
                self.assertEqual("main was not checked" in result.stderr, noted, result.stderr)
                note = "sh scripts/quality-gate.sh --only web-unit does"
                self.assertEqual(note in result.stderr, noted, result.stderr)
                self.assertEqual(bool(result.stderr), noted, result.stderr)


class BaseRevisionTests(unittest.TestCase):
    def test_single_commit_is_its_own_base(self):
        with tempfile.TemporaryDirectory() as directory:
            script = f"""set -eu
git init -q
git -c user.name=t -c user.email=t@example.com -c commit.gpgsign=false \\
  commit -q --allow-empty -m first
unset BAUKIT_BASE_REVISION BAUKIT_GATE_BASE
{gate_function("use_base_revision")}
use_base_revision
[ "$base_revision" = "$(git rev-parse HEAD)" ]
"""
            result = run_process(["sh", "-c", script], cwd=directory, capture_output=True)
        self.assertEqual(result.returncode, 0, result.stderr)


if __name__ == "__main__":
    unittest.main()
