"""The restore check reads databases only after CNPG gave its login the roles for them.

Runs the script of `read-sentinel` from restore-test.yaml on the PostgreSQL of its own image, and
plays restore-test and CNPG, which hand out the roles after the sentinel was read.
"""

from __future__ import annotations

import json
import subprocess
import textwrap
import time
import unittest
import uuid
from pathlib import Path

import yaml
from playwright_stack import DOCKER_RETRY
from process_runner import run_process, start_process

ROOT = Path(__file__).resolve().parents[1]
RESTORE_TEST = ROOT / "deploy/platform/postgres-cluster/restore-test.yaml"
DEADLINE_SECONDS = 60
LONGER_THAN_THREE_DENIED_DUMPS_SECONDS = 2
START = """
export PATH="$(pg_config --bindir):$PATH"
initdb -D /tmp/data -A trust -U postgres > /tmp/initdb.log
exec timeout 300 postgres -D /tmp/data -c listen_addresses=localhost -c fsync=off \\
  -c unix_socket_directories=/tmp
"""
DATABASES = """
CREATE ROLE product_owner LOGIN;
CREATE ROLE tenant;
CREATE DATABASE product OWNER product_owner;
CREATE DATABASE open_to_public OWNER tenant;
CREATE DATABASE closed_to_public OWNER tenant;
REVOKE CONNECT ON DATABASE closed_to_public FROM PUBLIC;
\\connect product
CREATE TABLE baukit_restore_sentinel (id integer, token text);
INSERT INTO baukit_restore_sentinel VALUES (1, 'token');
ALTER TABLE baukit_restore_sentinel OWNER TO product_owner;
\\connect open_to_public
CREATE TABLE notes (owner_id integer);
ALTER TABLE notes ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY;
ALTER TABLE notes OWNER TO tenant;
\\connect closed_to_public
CREATE TABLE notes (owner_id integer);
ALTER TABLE notes OWNER TO tenant;
"""
NAMES = ("product", "open_to_public", "closed_to_public")


def reader() -> dict:
    documents = yaml.safe_load_all(RESTORE_TEST.read_text())
    job = next(document for document in documents if document["kind"] == "CronJob")
    pod = job["spec"]["jobTemplate"]["spec"]["template"]["spec"]
    return next(one for one in pod["containers"] if one["name"] == "read-sentinel")


class RestoredCluster:
    """PostgreSQL of the check's image, with the files that the containers of its pod share."""

    def __init__(self, test: unittest.TestCase) -> None:
        self.name = f"baukit-restore-roles-{uuid.uuid4().hex[:12]}"
        container = reader()
        self.script = textwrap.dedent(container["args"][0])
        self.environment = {
            item["name"]: item["value"] for item in container["env"] if "value" in item
        }
        run_process([*DOCKER_RETRY, "docker", "pull", "--quiet", container["image"]], check=True)
        test.addCleanup(run_process, ["docker", "rm", "-fv", self.name], capture_output=True)
        folders = [f"--tmpfs={path}:uid=26" for path in ("/work", "/db-credentials", "/pgpass")]
        run_process(
            ["docker", "run", "-d", "--rm", "--network=none", f"--name={self.name}", *folders]
            + [container["image"], "sh", "-ec", START],
            check=True,
            capture_output=True,
        )
        self.until("pg_isready -q -h localhost")
        self.psql(DATABASES)
        self.shell(
            "printf product_owner > /db-credentials/username; printf x > /db-credentials/password"
        )
        self.shell("printf localhost > /work/restored-host")
        self.shell(f"printf '%s\\n' {' '.join(NAMES)} > /work/databases")

    def shell(self, command: str, stdin: str = "") -> str:
        done = run_process(
            ["docker", "exec", "-i", self.name, "sh", "-ec", command],
            input=stdin,
            capture_output=True,
            text=True,
        )
        if done.returncode != 0:
            raise AssertionError(f"{command}: {done.stderr}")
        return done.stdout

    def holds(self, condition: str) -> bool:
        command = ["docker", "exec", self.name, "sh", "-c", condition]
        return run_process(command, capture_output=True).returncode == 0

    def until(self, condition: str) -> None:
        deadline = time.monotonic() + DEADLINE_SECONDS
        while not self.holds(condition):
            if time.monotonic() > deadline:
                raise AssertionError(f"not within {DEADLINE_SECONDS} s: {condition}")
            time.sleep(0.1)

    def psql(self, sql: str) -> None:
        self.shell("psql -X -q -v ON_ERROR_STOP=1 -h localhost -U postgres", sql)

    def start_reader(self, test: unittest.TestCase, **changed: str) -> subprocess.Popen[str]:
        environment = self.environment | {"PGSSLMODE": "disable", "POLL_SECONDS": "1"} | changed
        variables = [f"--env={name}={value}" for name, value in environment.items()]
        process = start_process(
            ["docker", "exec", *variables, self.name, *("sh", "-ec", self.script)],
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
        )
        test.addCleanup(process.communicate)
        test.addCleanup(process.kill)
        return process


class RestoreTestRolesTest(unittest.TestCase):
    def test_every_database_is_read_although_the_roles_arrive_late(self) -> None:
        cluster = RestoredCluster(self)
        reading = cluster.start_reader(self, ALIVE_SECONDS=str(DEADLINE_SECONDS))
        cluster.until("[ -e /work/restored-sentinel ]")
        role = json.loads(cluster.shell("cat /work/reader-role.json"))
        time.sleep(LONGER_THAN_THREE_DENIED_DUMPS_SECONDS)
        cluster.psql(f"GRANT {', '.join(role['inRoles'])} TO {role['name']};")
        time.sleep(LONGER_THAN_THREE_DENIED_DUMPS_SECONDS)
        cluster.psql(f"ALTER ROLE {role['name']} BYPASSRLS;")
        output, _ = reading.communicate(timeout=DEADLINE_SECONDS)
        self.assertEqual(reading.returncode, 0, output)
        self.assertEqual(cluster.shell("cat /work/proven || :").split(), list(NAMES), output)

    def test_roles_that_never_arrive_end_the_check_with_their_own_message(self) -> None:
        cluster = RestoredCluster(self)
        reading = cluster.start_reader(self, WAIT_SECONDS="1")
        output, _ = reading.communicate(timeout=DEADLINE_SECONDS)
        self.assertEqual(reading.returncode, 1, output)
        self.assertIn("did not get its roles", cluster.shell("cat /work/read-failed"))
        self.assertFalse(cluster.holds("[ -e /work/databases-checked ]"))


if __name__ == "__main__":
    unittest.main()
