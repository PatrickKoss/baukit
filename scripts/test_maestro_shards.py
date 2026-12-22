import os
import shutil
import signal
import subprocess
import time
import unittest

import test_android_qa as qa
from process_runner import start_process

SLOW_TO_STOP = """
set +e
trap 'sleep 0.5; echo "ended $$" >> "$EVENTS"; exit 0' TERM
echo "started $$" >> "$EVENTS"
while kill -0 "$TEST_RUNNER_PID"; do sleep 0.05; done
"""
FLOW_REPORTS = r"""
flow="${*: -1}"
status=0
[[ "$flow" != *a-first.yaml ]] || status=1
while (($# > 1)); do
  case "$1" in
    --output) report="$2" ;;
    --output=*) report="${1#--output=}" ;;
  esac
  shift
done
echo "<testsuite failures=\"$status\"/>" > "$report"
exit "$status"
"""


class MaestroShardTests(unittest.TestCase):
    setUp = qa.AndroidQaTests.setUp
    executable = qa.AndroidQaTests.executable
    owned = qa.AndroidQaTests.owned
    flows = qa.AndroidQaTests.flows
    run_script = qa.AndroidQaTests.run_script
    sharded = qa.AndroidQaTests.sharded

    def log(self, name):
        return (self.mobile / f"maestro-debug/{name}.log").read_text()

    def test_every_flow_of_a_shard_keeps_its_own_log(self):
        result = self.sharded('echo "ran ${*: -1}"\n[[ "${*: -1}" != *a-first.yaml ]] || exit 1\n')
        self.assertEqual(result.returncode, 1, result.stderr)
        for log in (
            "shard-0/maestro-output-a-first",
            "shard-0/maestro-output-c-third",
            "shard-1/maestro-output-b-second",
        ):
            with self.subTest(log=log):
                flow = log.partition("output-")[2]
                self.assertEqual(self.log(log), f"ran .maestro/{flow}.yaml\n")

    def test_a_flow_that_runs_twice_keeps_both_logs_and_a_new_run_drops_them(self):
        self.flows("a.yaml")
        hook = self.scripts / "local.sh"
        hook.write_text("qa_maestro_flows() { echo .maestro/a.yaml; echo .maestro/a.yaml; }\n")
        self.executable(self.tools / "maestro", 'echo "${*: -1}"\n')
        self.assertEqual(self.run_script("run-maestro.sh", "android").returncode, 0)
        self.log("shard-0/maestro-output-a-2")
        hook.write_text("qa_maestro_flows() { echo .maestro/a.yaml; }\n")
        self.assertEqual(self.run_script("run-maestro.sh", "android").returncode, 0)
        logs = [path.name for path in (self.mobile / "maestro-debug/shard-0").glob("*.log")]
        self.assertEqual(logs, ["maestro-output-a.log"])

    def test_the_output_of_a_sharded_run_names_the_device_of_each_line(self):
        result = self.sharded('echo "ran ${*: -1}"\nprintf "no newline"\n')
        lines = result.stdout.splitlines()
        self.assertIn("[emulator-5556] ran .maestro/c-third.yaml", lines)
        self.assertIn("[emulator-5558] ran .maestro/b-second.yaml", lines)
        self.assertIn("[emulator-5558] no newline", lines)

    def test_every_flow_writes_its_own_report(self):
        reports = self.root / "reports"
        reports.mkdir()
        for output in (f"--output {reports}/run.xml", f"--output={reports}/run.xml"):
            with self.subTest(output=output):
                (self.scripts / "local.sh").write_text(
                    f"qa_maestro_args=(--format junit {output})\n"
                )
                result = self.sharded(FLOW_REPORTS)
                shutil.rmtree(self.mobile / ".maestro")
                self.assertEqual(result.returncode, 1, result.stderr)
                self.assertEqual(
                    {path.name: path.read_text() for path in reports.iterdir()},
                    {
                        "run-shard-0-a-first.xml": '<testsuite failures="1"/>\n',
                        "run-shard-0-c-third.xml": '<testsuite failures="0"/>\n',
                        "run-shard-1-b-second.xml": '<testsuite failures="0"/>\n',
                    },
                )

    def test_a_flow_that_writes_no_report_leaves_no_old_one(self):
        self.flows("a.yaml")
        (self.scripts / "local.sh").write_text(
            f"qa_maestro_args=(--format junit --output {self.root}/run.xml)\n"
        )
        old = self.root / "run-a.xml"
        old.write_text('<testsuite failures="0"/>\n')
        self.executable(self.tools / "maestro", "exit 1\n")
        self.assertEqual(self.run_script("run-maestro.sh", "android").returncode, 1)
        self.assertFalse(old.exists())

    def test_a_report_format_without_a_file_is_refused(self):
        self.flows("a.yaml")
        (self.scripts / "local.sh").write_text("qa_maestro_args=(--format junit)\n")
        self.executable(self.tools / "maestro", "exit 0\n")
        result = self.run_script("run-maestro.sh", "android")
        self.assertEqual(result.returncode, 2, result.stderr)
        self.assertIn("add --output FILE", result.stderr)


class MaestroSignalTests(unittest.TestCase):
    setUp = qa.AndroidQaTests.setUp
    executable = qa.AndroidQaTests.executable

    def start(self, devices):
        (self.state / "android-serial").write_text("".join(f"{name}\n" for name in devices))
        self.attached.touch()
        flows = self.mobile / ".maestro"
        flows.mkdir()
        for name in ("a.yaml", "b.yaml"):
            (flows / name).write_text("appId: test\n")
        self.executable(self.tools / "maestro", SLOW_TO_STOP)
        process = start_process(
            ["bash", str(self.scripts / "run-maestro.sh"), "android"],
            env=self.environment,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            start_new_session=True,
        )
        self.addCleanup(process.wait)
        self.addCleanup(process.kill)
        self.await_event("started", len(devices))
        return process

    def pids(self, event):
        lines = self.events.read_text().splitlines() if self.events.exists() else []
        return {line.split()[1] for line in lines if line.startswith(f"{event} ")}

    def await_event(self, event, count):
        deadline = time.monotonic() + qa.HANG_WATCHDOG_SECONDS
        while len(self.pids(event)) < count:
            self.assertLess(time.monotonic(), deadline, f"no {count} Maestro runs {event}")
            time.sleep(0.05)

    def test_maestro_has_ended_when_a_stopped_run_returns(self):
        for devices in (("emulator-5556",), ("emulator-5556", "emulator-5558")):
            for signals in ((signal.SIGTERM,), (signal.SIGINT, signal.SIGTERM)):
                with self.subTest(devices=devices, signals=signals):
                    self.stop_with(devices, signals)

    def stop_with(self, devices, signals):
        project = type(self)()
        project.setUp()
        try:
            process = project.start(devices)
            for number in signals:
                os.killpg(process.pid, number)
                time.sleep(0.1)
            status = process.wait(qa.HANG_WATCHDOG_SECONDS)
            self.assertIn(status, [128 + number for number in signals])
            self.assertEqual(project.pids("ended"), project.pids("started"))
        finally:
            project.doCleanups()


if __name__ == "__main__":
    unittest.main()
