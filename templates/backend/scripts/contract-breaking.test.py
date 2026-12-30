#!/usr/bin/env python3

import contextlib
import importlib.util
import io
import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).parent))
SPEC = importlib.util.spec_from_file_location(
    "contract_breaking", Path(__file__).with_name("contract-breaking.py")
)
contract = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = contract
SPEC.loader.exec_module(contract)

DROPPED = (
    "error at released.json, in API GET /items removed the required property `items/name` "
    "from the response with the `200` status [response-required-property-removed]."
)
WAIVER = {
    "id": "response-required-property-removed",
    "operation": "GET /items",
    "reason": "no client reads name since the 0.4 web release",
    "date": "2026-12-11",
}


class VerdictTest(unittest.TestCase):
    def test_a_dropped_field_reports_and_passes_during_0x(self) -> None:
        lines, status = contract.verdict([DROPPED], {}, "0.3.0")
        self.assertEqual(status, 0)
        self.assertIn(f"breaking {DROPPED}", lines)

    def test_a_dropped_field_fails_once_the_product_is_live(self) -> None:
        lines, status = contract.verdict([DROPPED], {"release": {"live": True}}, "0.3.0")
        self.assertEqual(status, 1)
        self.assertIn("[release] live is set", lines[-1])

    def test_a_dropped_field_fails_from_1_0(self) -> None:
        _, status = contract.verdict([DROPPED], {}, "1.0.0")
        self.assertEqual(status, 1)

    def test_a_waiver_lets_a_live_product_pass(self) -> None:
        manifest = {"release": {"live": True}, "openapi": {"breaking_waivers": [WAIVER]}}
        lines, status = contract.verdict([DROPPED], manifest, "1.2.0")
        self.assertEqual(status, 0)
        self.assertTrue(lines[0].startswith("waived (2026-12-11: no client reads name"))

    def test_a_waiver_for_another_operation_does_not_cover_the_change(self) -> None:
        other = {**WAIVER, "operation": "GET /orders"}
        manifest = {"release": {"live": True}, "openapi": {"breaking_waivers": [other]}}
        _, status = contract.verdict([DROPPED], manifest, "0.3.0")
        self.assertEqual(status, 1)

    def test_a_waiver_without_reason_or_date_is_refused(self) -> None:
        for broken in ({**WAIVER, "reason": " "}, {**WAIVER, "date": "soon"}):
            with self.assertRaises(SystemExit):
                contract.waivers({"openapi": {"breaking_waivers": [broken]}})

    def test_no_changes_pass(self) -> None:
        self.assertEqual(contract.verdict([], {"release": {"live": True}}, "2.0.0")[1], 0)


class NamedSidesTest(unittest.TestCase):
    def test_both_sides_print_without_absolute_paths(self) -> None:
        released = Path("work") / "released.json"
        line = (
            f"error at {released}, in API GET /items removed `name` "
            f"(working tree {contract.ROOT / 'backend/openapi.json'})"
        )
        named = contract.with_named_sides(line, released, "v1.2.0", "backend/openapi.json")
        self.assertEqual(
            named,
            "error at v1.2.0:backend/openapi.json, in API GET /items removed `name` "
            "(working tree backend/openapi.json)",
        )


def git(repo: Path, *args: str) -> str:
    env = {
        **os.environ,
        "GIT_AUTHOR_NAME": "Test",
        "GIT_AUTHOR_EMAIL": "test@example.com",
        "GIT_COMMITTER_NAME": "Test",
        "GIT_COMMITTER_EMAIL": "test@example.com",
        "GIT_CONFIG_GLOBAL": "/dev/null",
        "GIT_CONFIG_NOSYSTEM": "1",
    }
    result = contract.run_process(
        ["git", *args],
        cwd=repo,
        env=env,
        capture_output=True,
        text=True,
        check=True,
    )
    return result.stdout.strip()


def write_product_files(
    repo: Path,
    *,
    schema: str,
    version: str = "0.1.0",
    live: bool = False,
) -> None:
    manifest = '[openapi]\nschema = "backend/openapi.json"\n'
    if live:
        manifest += "\n[release]\nlive = true\n"
    (repo / "baukit.toml").write_text(manifest, encoding="utf-8")
    backend = repo / "backend"
    backend.mkdir(exist_ok=True)
    (backend / "Cargo.toml").write_text(
        f'[package]\nname = "demo"\nversion = "{version}"\n',
        encoding="utf-8",
    )
    (backend / "openapi.json").write_text(schema, encoding="utf-8")


def commit_all(repo: Path, message: str) -> str:
    git(repo, "add", ".")
    git(repo, "commit", "-m", message)
    return git(repo, "rev-parse", "HEAD")


def make_fake_oasdiff(directory: Path) -> tuple[Path, Path]:
    log = directory / "oasdiff-base.txt"
    script = directory / "fake-oasdiff.py"
    script.write_text(
        "#!/usr/bin/env python3\n"
        "import pathlib, sys\n"
        f"pathlib.Path({str(log)!r}).write_text(pathlib.Path(sys.argv[2]).read_text())\n",
        encoding="utf-8",
    )
    script.chmod(0o755)
    return script, log


class BaseSelectionTest(unittest.TestCase):
    def run_contract(self, repo: Path, oasdiff: Path) -> tuple[int, str, str]:
        counts = repo / ".counts"
        stdout = io.StringIO()
        with (
            mock.patch.object(contract, "ROOT", repo),
            mock.patch.dict(os.environ, {"BAUKIT_GATE_COUNTS": str(counts)}),
            contextlib.redirect_stdout(stdout),
        ):
            status = contract.main(["--oasdiff", str(oasdiff)])
        recorded = counts.read_text(encoding="utf-8") if counts.exists() else ""
        return status, stdout.getvalue(), recorded

    def init_repo_with_origin(
        self,
        work: Path,
        *,
        version: str = "0.1.0",
        live: bool = False,
    ) -> tuple[Path, Path, str]:
        origin = work / "origin"
        origin.mkdir()
        git(origin, "init", "--initial-branch=main")
        write_product_files(origin, schema='{"v": 1}\n', version=version, live=live)
        first = commit_all(origin, "initial")
        repo = work / "repo"
        git(work, "clone", str(origin), str(repo))
        return origin, repo, first

    def test_no_tag_on_branch_compares_with_origin_main_merge_base(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp)
            _, repo, main_sha = self.init_repo_with_origin(work)
            git(repo, "checkout", "-b", "feature")
            write_product_files(repo, schema='{"v": 2}\n')
            commit_all(repo, "branch change")
            oasdiff, log = make_fake_oasdiff(work)

            status, output, recorded = self.run_contract(repo, oasdiff)

            self.assertEqual(status, 0)
            self.assertIn(f"contract-breaking: backend/openapi.json since {main_sha}", output)
            self.assertEqual(log.read_text(encoding="utf-8"), '{"v": 1}\n')
            self.assertIn("checked 1 OpenAPI schemas", recorded)

    def test_unpushed_commits_on_main_compare_with_origin_main(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp)
            _, repo, first_sha = self.init_repo_with_origin(work)
            for schema in ('{"v": 2}\n', '{"v": 3}\n'):
                write_product_files(repo, schema=schema)
                commit_all(repo, "another version")
            oasdiff, log = make_fake_oasdiff(work)

            _, output, _ = self.run_contract(repo, oasdiff)

            self.assertIn(f"since {first_sha}", output)
            self.assertEqual(log.read_text(encoding="utf-8"), '{"v": 1}\n')

    def test_pushed_main_compares_with_first_parent(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp)
            _, repo, first_sha = self.init_repo_with_origin(work)
            write_product_files(repo, schema='{"v": 2}\n')
            pushed = commit_all(repo, "second on main")
            git(repo, "update-ref", "refs/remotes/origin/main", pushed)
            oasdiff, log = make_fake_oasdiff(work)

            status, output, recorded = self.run_contract(repo, oasdiff)

            self.assertEqual(status, 0)
            self.assertIn(f"since {first_sha}", output)
            self.assertEqual(log.read_text(encoding="utf-8"), '{"v": 1}\n')
            self.assertIn("checked 1 OpenAPI schemas", recorded)

    def test_shallow_clone_without_history_passes_when_not_enforced(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp)
            origin, _, _ = self.init_repo_with_origin(work, version="0.1.0", live=False)
            write_product_files(origin, schema='{"v": 2}\n', version="0.1.0", live=False)
            commit_all(origin, "second")
            shallow = work / "shallow"
            git(work, "clone", "--depth", "1", origin.as_uri(), str(shallow))
            oasdiff, log = make_fake_oasdiff(work)

            status, output, recorded = self.run_contract(shallow, oasdiff)

            self.assertEqual(status, 0)
            self.assertFalse(log.exists())
            self.assertIn("merge base", output)
            self.assertIn("empty ", recorded)
            self.assertIn("merge base", recorded)

    def test_shallow_clone_without_history_fails_when_enforced(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp)
            origin, _, _ = self.init_repo_with_origin(work, version="0.1.0", live=True)
            write_product_files(origin, schema='{"v": 2}\n', version="0.1.0", live=True)
            commit_all(origin, "second")
            shallow = work / "shallow"
            git(work, "clone", "--depth", "1", origin.as_uri(), str(shallow))
            oasdiff, log = make_fake_oasdiff(work)

            status, output, recorded = self.run_contract(shallow, oasdiff)

            self.assertEqual(status, 1)
            self.assertFalse(log.exists())
            self.assertIn("fetch", output.lower())
            self.assertIn("tag", output.lower())
            self.assertIn("empty ", recorded)

    def test_tag_wins_over_merge_base(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp)
            _, repo, _ = self.init_repo_with_origin(work)
            git(repo, "checkout", "-b", "feature")
            write_product_files(repo, schema='{"v": 2}\n')
            commit_all(repo, "tagged release")
            git(repo, "tag", "v0.1.0")
            write_product_files(repo, schema='{"v": 3}\n')
            commit_all(repo, "after tag")
            oasdiff, log = make_fake_oasdiff(work)

            status, output, recorded = self.run_contract(repo, oasdiff)

            self.assertEqual(status, 0)
            self.assertIn("contract-breaking: backend/openapi.json since v0.1.0", output)
            self.assertEqual(log.read_text(encoding="utf-8"), '{"v": 2}\n')
            self.assertIn("checked 1 OpenAPI schemas", recorded)


if __name__ == "__main__":
    unittest.main()
