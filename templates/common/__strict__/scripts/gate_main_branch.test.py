import http.server
import importlib.util
import os
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPTS))
spec = importlib.util.spec_from_file_location("gate_main_branch", SCRIPTS / "gate_main_branch.py")
main_branch = importlib.util.module_from_spec(spec)
sys.modules["gate_main_branch"] = main_branch
spec.loader.exec_module(main_branch)

MERGE = "run: git merge origin/main"


class RepositoryTestCase(unittest.TestCase):
    """A product checkout on branch `work`, its bare remote, and a second clone that moves main."""

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.base = Path(directory.name).resolve()
        self.environment = {
            "PATH": os.environ["PATH"],
            "RUSTC_WRAPPER": "",
            "HOME": str(self.base / "home"),
            "GIT_CONFIG_NOSYSTEM": "1",
            "PYTHONDONTWRITEBYTECODE": "1",
            "PYTHONPATH": str(Path(sys.modules["process_runner"].__file__).parent),
        }
        (self.base / "home").mkdir()
        (self.base / "home/.gitconfig").write_text(
            "[user]\nname = t\nemail = t@example.com\n[init]\ndefaultBranch = main\n"
        )
        self.remote = self.base / "remote.git"
        self.other = self.base / "other"
        self.root = self.base / "product"
        self.git(self.base, "init", "-q", "--bare", str(self.remote))
        self.git(self.base, "clone", "-q", str(self.remote), str(self.other))
        self.move_main("first")
        self.git(self.base, "clone", "-q", str(self.remote), str(self.root))
        self.git(self.root, "switch", "-qc", "work")
        self.commit(self.root, "own work")

    def git(self, root, *arguments):
        return subprocess.run(
            ["git", *arguments],
            cwd=root,
            env=self.environment,
            check=True,
            capture_output=True,
            text=True,
        ).stdout.strip()

    def commit(self, root, name):
        (root / name).write_text(f"{name}\n")
        self.git(root, "add", "--", name)
        self.git(root, "commit", "-qm", name)

    def move_main(self, name):
        self.commit(self.other, name)
        self.git(self.other, "push", "-q", "origin", "HEAD:main")

    def check(self, root=None, timeout=main_branch.FETCH_TIMEOUT_SECONDS, **environment):
        return main_branch.check_main(
            root or self.root, {**self.environment, **environment}, timeout
        )

    def assert_unknown(self, check, reason):
        self.assertIs(check.state, main_branch.MainState.UNKNOWN, check.message)
        self.assertIn("main was not checked", check.message)
        self.assertIn(reason, check.message)


class CheckMainTests(RepositoryTestCase):
    def test_a_branch_behind_main_names_the_merge_that_fixes_it(self):
        self.assertIs(self.check().state, main_branch.MainState.CONTAINED)
        self.move_main("second")
        behind = self.check()
        self.assertIs(behind.state, main_branch.MainState.BEHIND)
        self.assertIn(MERGE, behind.message)
        self.git(self.root, "merge", "-q", "--no-edit", "origin/main")
        self.assertIs(self.check().state, main_branch.MainState.CONTAINED)

    def test_the_fetch_moves_only_the_remote_tracking_ref_of_main(self):
        self.git(self.other, "push", "-q", "origin", "HEAD:another", "HEAD:refs/tags/v1")
        self.move_main("second")
        self.git(self.root, "remote", "set-head", "origin", "--delete")
        self.git(self.root, "config", "fetch.prune", "true")
        self.git(self.root, "update-ref", "refs/remotes/origin/gone", "HEAD")
        (self.root / "first").write_text("edited\n")
        (self.root / "staged").write_text("staged\n")
        self.git(self.root, "add", "staged")

        def snapshot():
            refs = self.git(self.root, "for-each-ref", "--format=%(refname) %(objectname)")
            files = {
                str(path.relative_to(self.root)): path.read_bytes()
                for path in self.root.rglob("*")
                if path.is_file() and ".git" not in path.parts
            }
            index = self.git(self.root, "ls-files", "--stage")
            git_files = sorted(path.name for path in (self.root / ".git").iterdir())
            head = self.git(self.root, "symbolic-ref", "HEAD")
            return dict(line.split() for line in refs.splitlines()), (files, index, git_files, head)

        refs_before, rest_before = snapshot()
        self.check()
        refs_after, rest_after = snapshot()
        self.assertEqual(rest_after, rest_before)
        main = self.git(self.other, "rev-parse", "HEAD")
        self.assertEqual(refs_after, {**refs_before, main_branch.TRACKING_REF: main})

    def test_a_detached_head_is_compared_like_a_branch(self):
        self.git(self.root, "switch", "-q", "--detach")
        self.assertIs(self.check().state, main_branch.MainState.CONTAINED)
        self.move_main("second")
        self.assertIs(self.check().state, main_branch.MainState.BEHIND)

    def test_a_linked_worktree_is_compared_with_its_own_head(self):
        worktree = self.base / "linked"
        self.git(self.root, "worktree", "add", "-q", "-b", "linked", str(worktree))
        self.move_main("second")
        self.assertIs(self.check(worktree).state, main_branch.MainState.BEHIND)
        self.git(worktree, "merge", "-q", "--no-edit", "origin/main")
        self.assertIs(self.check(worktree).state, main_branch.MainState.CONTAINED)
        self.assertIs(self.check().state, main_branch.MainState.BEHIND)

    def shallow_clone(self):
        shallow = self.base / "shallow"
        self.git(self.base, "clone", "-q", "--depth", "1", f"file://{self.remote}", str(shallow))
        return shallow

    def test_a_shallow_clone_passes_when_it_holds_main(self):
        shallow = self.shallow_clone()
        self.commit(shallow, "own")
        self.assertIs(self.check(shallow).state, main_branch.MainState.CONTAINED)

    def test_a_shallow_clone_that_lacks_the_history_is_not_called_behind(self):
        self.git(self.root, "push", "-q", "origin", "work")
        shallow = self.base / "shallow"
        self.git(
            self.base,
            "clone",
            "-q",
            "--depth",
            "1",
            "--branch",
            "work",
            f"file://{self.remote}",
            str(shallow),
        )
        self.assert_unknown(self.check(shallow), "run: git fetch --unshallow origin")
        self.git(shallow, "fetch", "-q", "--unshallow", "origin")
        self.assertIs(self.check(shallow).state, main_branch.MainState.CONTAINED)

    def test_checkouts_without_anything_to_compare_are_reported(self):
        plain = self.base / "plain"
        plain.mkdir()
        self.assert_unknown(self.check(plain), "not a git repository")
        self.git(plain, "init", "-q")
        self.assert_unknown(self.check(plain), "HEAD has no commit yet")
        self.commit(plain, "a")
        self.assert_unknown(self.check(plain), "has no remote origin")

    def test_a_remote_without_main_is_reported(self):
        self.git(self.remote, "branch", "-m", "main", "trunk")
        self.assert_unknown(self.check(), "couldn't find remote ref refs/heads/main")

    def test_hosted_ci_does_not_fetch(self):
        self.move_main("second")
        before = self.git(self.root, "rev-parse", "origin/main")
        self.assert_unknown(self.check(GITHUB_ACTIONS="true"), "tests the merge result")
        self.assertEqual(self.git(self.root, "rev-parse", "origin/main"), before)

    def test_an_unreachable_remote_is_reported(self):
        self.git(self.root, "remote", "set-url", "origin", str(self.base / "missing.git"))
        self.assert_unknown(self.check(), "the fetch failed: fatal:")

    def test_a_hanging_remote_ends_at_the_timeout(self):
        pid_file = self.base / "helper.pid"
        helper = self.base / "hang.sh"
        helper.write_text(f"#!/bin/sh\necho $$ > {pid_file}\nexec sleep 60\n")
        helper.chmod(0o755)
        self.git(self.root, "config", "protocol.ext.allow", "always")
        self.git(self.root, "remote", "set-url", "origin", f"ext::{helper}")
        started = time.monotonic()
        self.assert_unknown(self.check(timeout=1), "took longer than 1 s")
        self.assertLess(time.monotonic() - started, 20)
        self.assert_gone(int(pid_file.read_text()))

    def assert_gone(self, pid):
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            listing = subprocess.run(
                ["ps", "-o", "stat=", "-p", str(pid)], capture_output=True, text=True, check=False
            ).stdout.strip()
            if not listing or listing.startswith("Z"):
                return
            time.sleep(0.05)
        self.fail(f"process {pid} outlived the fetch")

    def test_a_remote_that_wants_a_password_asks_nobody(self):
        class Unauthorized(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                self.send_response(401)
                self.send_header("WWW-Authenticate", 'Basic realm="git"')
                self.send_header("Content-Length", "0")
                self.end_headers()

            def log_message(self, *_arguments):
                pass

        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Unauthorized)
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        asked = self.base / "asked"
        askpass = self.base / "askpass.sh"
        askpass.write_text(f"#!/bin/sh\ntouch {asked}\necho secret\n")
        askpass.chmod(0o755)
        url = f"http://127.0.0.1:{server.server_port}/product.git"
        self.git(self.root, "remote", "set-url", "origin", url)
        self.git(self.root, "config", "core.askPass", str(askpass))
        self.assert_unknown(
            self.check(GIT_ASKPASS=str(askpass), SSH_ASKPASS=str(askpass)), "the fetch failed"
        )
        self.assertFalse(asked.exists())


class GateRunTests(RepositoryTestCase):
    def setUp(self):
        super().setUp()
        self.ran = self.base / "ran"
        self.script = self.base / "steps.sh"
        self.script.write_text(
            'if [ "$1" = --list-steps ]; then\n'
            "  printf '%s\\n' 'lint fast - always -' 'tests backend - selected -'\n"
            "  exit 0\n"
            f'fi\necho "$2" >> "{self.ran}"\n'
        )
        self.settings = self.base / "settings.toml"
        self.settings.write_text('[quality.affected]\n"**" = ["backend"]\n')

    def gate(self, *extra):
        self.ran.unlink(missing_ok=True)
        result = subprocess.run(
            [
                sys.executable,
                str(SCRIPTS / "gate.py"),
                "run",
                "--script",
                f"sh {self.script}",
                "--settings",
                str(self.settings),
                "--log-dir",
                str(self.base / "logs"),
                *extra,
            ],
            cwd=self.root,
            env={
                **self.environment,
                "BAUKIT_GATE_DISK_FLOOR_GB": "0",
                "BAUKIT_GATE_CACHE": "off",
                "BAUKIT_GATE_ADMISSION": "off",
                "BAUKIT_GATE_CORES": "2",
            },
            capture_output=True,
            text=True,
            check=False,
        )
        ran = self.ran.read_text().split() if self.ran.exists() else []
        return result.returncode, sorted(ran), result.stdout + result.stderr

    def test_a_full_run_behind_main_fails_before_any_step_and_passes_after_the_merge(self):
        self.move_main("second")
        status, ran, output = self.gate()
        self.assertEqual((status, ran), (2, []), output)
        self.assertIn(MERGE, output)
        self.git(self.root, "merge", "-q", "--no-edit", "origin/main")
        status, ran, output = self.gate()
        self.assertEqual((status, ran), (0, ["lint", "tests"]), output)
        self.assertNotIn("main was not checked", output)

    def test_the_release_tier_behind_main_fails_too(self):
        self.move_main("second")
        self.assertEqual(self.gate("--tier", "release")[:2], (2, []))

    def test_affected_and_only_runs_behind_main_warn(self):
        self.move_main("second")
        for extra in (("--affected", "HEAD^"), ("--only", "tests")):
            with self.subTest(extra=extra):
                status, ran, output = self.gate(*extra)
                self.assertEqual(status, 0, output)
                self.assertIn("tests", ran)
                self.assertIn("gate: warning: HEAD does not contain main", output)
                self.assertIn(MERGE, output)

    def test_a_full_run_without_network_warns_and_runs(self):
        self.git(self.root, "remote", "set-url", "origin", str(self.base / "missing.git"))
        status, ran, output = self.gate()
        self.assertEqual((status, ran), (0, ["lint", "tests"]), output)
        self.assertIn("gate: warning: main was not checked: the fetch failed", output)

    def test_a_plan_does_not_fetch(self):
        self.move_main("second")
        before = self.git(self.root, "rev-parse", "origin/main")
        status, ran, output = self.gate("--plan")
        self.assertEqual((status, ran), (0, []), output)
        self.assertEqual(self.git(self.root, "rev-parse", "origin/main"), before)

    def test_a_single_step_warns(self):
        self.move_main("second")
        result = subprocess.run(
            [sys.executable, str(SCRIPTS / "gate_main_branch.py")],
            cwd=self.root,
            env=self.environment,
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual((result.returncode, result.stdout), (0, ""))
        self.assertIn(MERGE, result.stderr)


if __name__ == "__main__":
    unittest.main()
