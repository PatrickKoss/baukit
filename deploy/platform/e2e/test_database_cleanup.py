import importlib.util
import os
import re
import tempfile
import unittest
from pathlib import Path

import yaml

E2E = Path(__file__).resolve().parent
END_SESSIONS = E2E / "end-sessions.sh"
SUITES = sorted(
    path
    for folder in ("tests", "node-tests")
    for path in E2E.glob(f"{folder}/*/chainsaw-test.yaml")
)
SUITES_ON_THE_SHARED_CLUSTER = {
    "database-certificate",
    "database-roles",
    "database-rotation",
    "tenant-postgres",
}
DROP = re.compile(r"kubectl -n postgres delete database (.*)")

# Finishes the Job with JOB_STATE and keeps what is applied. From then on, the call with FAILS fails.
KUBECTL = """#!/usr/bin/env bash
echo "$*" >>"$CALLS"
[ -z "$FAILS" ] || [ ! -s "$APPLIED" ] || [[ "$*" != *"$FAILS"* ]] || exit 1
case "$*" in
  *"apply -f -") cat >>"$APPLIED"; echo --- >>"$APPLIED" ;;
  *"create secret"*) echo 'kind: Secret' ;;
  *"get cluster"*) printf postgres:18 ;;
  *"get job"*) printf %s "$JOB_STATE" ;;
esac
"""


def load_process_runner():
    path = E2E.parents[2] / "scripts/process_runner.py"
    spec = importlib.util.spec_from_file_location("process_runner", path)
    if spec is None or spec.loader is None:
        raise ImportError(f"cannot load {path}")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


process_runner = load_process_runner()


def cleanup_scripts(suite):
    for step in yaml.safe_load(suite.read_text())["spec"]["steps"]:
        for operation in [*step.get("finally", []), *step.get("cleanup", [])]:
            if "script" in operation:
                yield operation["script"]["content"].strip()


class SuiteCleanupTests(unittest.TestCase):
    def test_a_failed_command_fails_the_cleanup(self):
        for suite in SUITES:
            for script in cleanup_scripts(suite):
                if "\n" in script:
                    with self.subTest(suite=suite.parent.name, script=script[:80]):
                        self.assertTrue(script.startswith("set -eu\n"))

    def test_sessions_end_before_the_database_goes(self):
        found = set()
        for suite in SUITES:
            for script in cleanup_scripts(suite):
                lines = script.splitlines()
                drops = [index for index, line in enumerate(lines) if DROP.search(line)]
                if not drops:
                    continue
                found.add(suite.parent.name)
                with self.subTest(suite=suite.parent.name):
                    ending = next(i for i, line in enumerate(lines) if "end-sessions.sh" in line)
                    gone = next(i for i, line in enumerate(lines) if "delete namespace" in line)
                    self.assertLess(gone, ending)
                    self.assertLess(ending, drops[0])
                    ended = set(lines[ending].split()[1:])
                    for index in drops:
                        self.assertIn("--wait=true", lines[index])
                        self.assertLessEqual(self.dropped_databases(lines[index]), ended)
        self.assertEqual(found, SUITES_ON_THE_SHARED_CLUSTER)

    def dropped_databases(self, line):
        names = [word for word in DROP.search(line).group(1).split() if not word.startswith("--")]
        tenants = "ab" if any("$tenant" in name for name in names) else " "
        return {
            name.replace("$tenant", tenant).replace("-", "_")
            for name in names
            for tenant in tenants
        }


class EndSessionsTests(unittest.TestCase):
    def end_sessions(self, *databases, job_state="Complete", fails=""):
        with tempfile.TemporaryDirectory() as tmp:
            calls, applied, stub = (Path(tmp) / name for name in ("calls", "applied", "kubectl"))
            calls.touch()
            applied.touch()
            stub.write_text(KUBECTL)
            stub.chmod(0o755)
            result = process_runner.run_process(
                ["bash", str(END_SESSIONS), *databases],
                capture_output=True,
                text=True,
                env={
                    **os.environ,
                    "PATH": f"{tmp}:{os.environ['PATH']}",
                    "CALLS": str(calls),
                    "APPLIED": str(applied),
                    "JOB_STATE": job_state,
                    "FAILS": fails,
                },
            )
            objects = {
                document["kind"]: document
                for document in yaml.safe_load_all(applied.read_text())
                if document
            }
            return result, calls.read_text().splitlines(), objects

    def test_ends_the_sessions_of_every_named_database_and_no_other(self):
        result, calls, objects = self.end_sessions("e2e_iso_a", "e2e_iso_b")
        self.assertEqual(result.returncode, 0, result.stderr)
        container = objects["Job"]["spec"]["template"]["spec"]["containers"][0]
        self.assertEqual(container["image"], "postgres:18")
        self.assertIn("pg_terminate_backend(pid, 10000)", container["args"][0])
        self.assertTrue(
            container["args"][0].endswith("WHERE datname IN ('e2e_iso_a','e2e_iso_b')"),
            container["args"][0],
        )
        self.assertFalse([call for call in calls if " exec " in f" {call} "])

    def test_removes_its_superuser_whatever_happens(self):
        for outcome in (
            {},
            {"job_state": "Failed"},
            {"fails": "wait databaserole"},
        ):
            with self.subTest(outcome=outcome):
                result, calls, objects = self.end_sessions("e2e_roles", **outcome)
                self.assertEqual(result.returncode == 0, outcome == {}, result.stderr)
                role = objects["DatabaseRole"]
                self.assertEqual(role["spec"]["databaseRoleReclaimPolicy"], "delete")
                removal = f"-n postgres delete databaserole {role['metadata']['name']} "
                created = next(i for i, call in enumerate(calls) if call == "apply -f -")
                self.assertTrue(any(call.startswith(removal) for call in calls[created:]))

    def test_a_superuser_that_stays_fails_the_call(self):
        result, _, _ = self.end_sessions("e2e_roles", fails="delete databaserole")
        self.assertNotEqual(result.returncode, 0)

    def test_refuses_anything_but_database_names(self):
        for databases in ((), ("e2e_roles') OR ('1'='1",), ("e2e-roles",)):
            with self.subTest(databases=databases):
                result, calls, _ = self.end_sessions(*databases)
                self.assertEqual(result.returncode, 2)
                self.assertEqual(calls, [])


if __name__ == "__main__":
    unittest.main()
