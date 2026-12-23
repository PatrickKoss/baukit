import base64
import concurrent.futures
import fcntl
import http.server
import json
import os
import re
import secrets
import shutil
import threading
import time
import unittest
import urllib.parse
from pathlib import Path

import test_android_qa as qa

REPOSITORY = Path(__file__).resolve().parents[1]
REGISTRY_MIRRORS = REPOSITORY / "deploy/platform/registry-mirrors.sh"
ADB_SCAN_SCRIPTS = (
    qa.TEMPLATES / "scripts/qa/android-env.sh",
    qa.TEMPLATES / "scripts/qa/android-broker.sh",
    REPOSITORY / "scripts/expo-android-conformance.sh",
)

WARM_POOL_ADB = r"""
printf 'adb %s\n' "$*" >> "$EVENTS"
[[ "$*" != *' shell '* ]] || cat >/dev/null
slot_file() {
  echo "$POOL_STATE/$1"
}
case "$*" in
  devices)
    printf 'List of devices attached\n'
    for f in "$POOL_STATE"/running-emulator-*; do
      [[ -e "$f" ]] || continue
      serial="${f##*/running-}"
      printf '%s\tdevice\n' "$serial"
    done ;;
  *'get-state')
    serial="$2"
    if [[ -f "$(slot_file "unhealthy-$serial")" ]]; then
      echo offline
      exit 1
    fi
    if [[ -f "$(slot_file "running-$serial")" ]]; then
      echo device
    else
      exit 1
    fi ;;
  *'getprop sys.boot_completed')
    serial="$2"
    if [[ -f "$(slot_file "running-$serial")" && ! -f "$(slot_file "not-booted-$serial")" ]]; then
      echo 1
    fi ;;
  *'emu avd name')
    cat "$(slot_file "running-$2")" ;;
  *'emu kill')
    serial="$2"
    rm -f "$(slot_file "running-$serial")" \
      "$(slot_file "unhealthy-$serial")" \
      "$(slot_file "not-booted-$serial")" ;;
  *' install -r '*)
    [[ "${FAILURE:-}" != install ]] || { echo 'Failure [INSTALL_FAILED_OLDER_SDK]'; exit 18; } ;;
  *'pidof com.android.systemui') echo 321 ;;
  *'dumpsys activity service com.android.systemui/.keyguard.KeyguardService')
    [[ -f "$(slot_file "stuck-$2")" ]] ||
      echo 'SERVICE com.android.systemui/.keyguard.KeyguardService 1 pid=321' ;;
  *'dumpsys window displays') echo '  mCurrentFocus=Window{1 u0 com.android.launcher3/.Launcher}' ;;
  *'cat /proc/stat') printf 'cpu  10 0 10 80 0 0 0 0 0 0\ncpu0 10 0 10 80 0 0 0 0 0 0\n' ;;
  *'ip -4 route get 10.0.2.2') echo '10.0.2.2 dev wlan0 src 10.0.2.16 uid 0' ;;
  *logcat*)
    serial="$2"
    if [[ -f "$(slot_file "anr-$serial")" ]]; then
      echo 'am_anr: [0,123,com.android.systemui,1,reason]'
    fi ;;
  *'dumpsys activity lastanr')
    serial="$2"
    if [[ -f "$(slot_file "anr-$serial")" ]]; then
      printf 'ANR in com.android.systemui\nPID: 123\nReason: timeout\n'
    fi ;;
  *'emu avd snapshot save '*)
    if [[ "${FAILURE:-}" == snapshot-save ]]; then
      echo 'KO: Device does not support snapshots'
      exit 0
    fi
    serial="$2"
    mkdir -p "$ANDROID_AVD_HOME/$(<"$(slot_file "running-$serial")").avd/snapshots/${@: -1}"
    echo OK ;;
  *'emu avd snapshot list')
    [[ "${FAILURE:-}" != snapshot-list ]] || exit 19
    printf 'List of snapshots present on all disks:\n'
    printf 'ID        TAG                 VM SIZE                DATE       VM CLOCK\n'
    printf -- '--        baukit-clean-0123456789ab  1.2G 2026-01-01 00:00:00 00:01:00\nOK\n' ;;
esac
exit 0
"""

WARM_POOL_EMULATOR = r"""
port=""
avd=""
snapshot=""
args=("$@")
for ((i = 0; i < ${#args[@]}; i++)); do
  case "${args[i]}" in
    -port) port="${args[i + 1]}" ;;
    -avd) avd="${args[i + 1]}" ;;
    -snapshot) snapshot="${args[i + 1]}" ;;
  esac
done
printf 'emulator avd=%s port=%s snapshot=%s\n' "$avd" "$port" "$snapshot" >> "$EVENTS"
rm -f \
  "$POOL_STATE/unhealthy-emulator-$port" \
  "$POOL_STATE/anr-emulator-$port" \
  "$POOL_STATE/stuck-emulator-$port" \
  "$POOL_STATE/not-booted-emulator-$port"
running="$POOL_STATE/running-emulator-$port"
printf '%s' "$avd" > "$running"
trap 'rm -f "$running"' EXIT
trap 'exit 143' TERM
while [[ -e "$running" ]] && kill -0 "$TEST_RUNNER_PID"; do sleep 0.05; done
"""


class AndroidWarmPoolTests(unittest.TestCase):
    def setUp(self):
        qa.AndroidQaTests.setUp(self)
        self.pool_dir = self.root / "pool"
        self.pool_state = self.root / "pool-state"
        self.host_lock = self.root / "xdg-cache/baukit/android-emulators.lock"
        self.pool_state.mkdir()
        self.environment.pop("CI", None)
        self.environment.pop("BAUKIT_QA_ANDROID_WARM_POOL", None)
        self.environment.update(
            {
                "POOL_STATE": str(self.pool_state),
                "BAUKIT_QA_ANDROID_POOL_DIR": str(self.pool_dir),
                "BAUKIT_QA_ANDROID_POOL_SIZE": "2",
                "BAUKIT_QA_ANDROID_POOL_BASE_PORT": "5700",
                "BAUKIT_QA_ANDROID_POOL_IDLE_TTL_SECONDS": "0",
                "BAUKIT_QA_ANDROID_POOL_POLL_SECONDS": "0.05",
                "BAUKIT_QA_ANDROID_POOL_WAIT_SECONDS": "1",
                "BAUKIT_QA_ANDROID_EMULATORS": "1",
                "BAUKIT_QA_ANDROID_WIFI": "0",
                "BAUKIT_QA_HEADLESS": "1",
            }
        )
        self.executable(self.sdk / "platform-tools/adb", WARM_POOL_ADB)
        self.executable(self.sdk / "emulator/emulator", WARM_POOL_EMULATOR)
        self.prepare_start()

    executable = qa.AndroidQaTests.executable
    run_script = qa.AndroidQaTests.run_script
    prepare_start = qa.AndroidQaTests.prepare_start

    def events_list(self):
        return self.events.read_text().splitlines() if self.events.exists() else []

    def test_an_occupied_adb_port_stops_the_start_before_the_emulator_launches(self):
        qa.listen_on(self.root / "proc", 5701)
        start = self.run_script("android-env.sh", "start")
        self.assertEqual(start.returncode, 1, start.stderr)
        self.assertIn("127.0.0.1:5701, the adb port of emulator-5700", start.stderr)
        self.assertIn("BAUKIT_QA_ANDROID_POOL_BASE_PORT", start.stderr)
        self.assertFalse([event for event in self.events_list() if event.startswith("emulator ")])
        self.assertFalse((self.pool_dir / "slot-0.lease").exists())

    def test_pool_emulators_start_behind_the_adb_relay(self):
        (self.scripts / "android-emulator.sh").write_text('echo "$1" > "$RELAYED"\nexec "$@"\n')
        relayed = self.root / "relayed"
        start = self.run_script("android-env.sh", "start", RELAYED=str(relayed))
        self.assertEqual(start.returncode, 0, start.stderr)
        self.assertEqual(relayed.read_text().strip(), str(self.sdk / "emulator/emulator"))

    def start_in_project(self, name, **overrides):
        return self.run_script(
            "android-env.sh",
            "start",
            BAUKIT_QA_STATE_DIR=str(self.root / name / ".qa"),
            XDG_CACHE_HOME=str(self.root / name / "cache"),
            **overrides,
        )

    def serial_of(self, name):
        return (self.root / name / ".qa/android-serial").read_text().strip()

    def test_the_pool_picks_a_free_port_pair_and_leaves_running_emulators_alone(self):
        self.environment.pop("BAUKIT_QA_ANDROID_POOL_BASE_PORT")
        qa.listen_on(self.root / "proc", 5584, 5585, 5583)
        start = self.start_in_project("project-a")
        self.assertEqual(start.returncode, 0, start.stderr)
        self.assertEqual(self.serial_of("project-a"), "emulator-5580")
        self.assertFalse([event for event in self.events_list() if "-s emulator-5584" in event])

    def test_a_full_port_range_stops_the_start(self):
        self.environment.pop("BAUKIT_QA_ANDROID_POOL_BASE_PORT")
        qa.listen_on(self.root / "proc", *range(5554, 5586))
        start = self.start_in_project("project-a")
        self.assertEqual(start.returncode, 1, start.stderr)
        self.assertIn("no free emulator port pair from 5554 to 5585", start.stderr)
        self.assertFalse((self.pool_dir / "slot-0.lease").exists())

    def test_a_missing_second_port_pair_leaves_the_leases_as_they_were(self):
        self.environment.pop("BAUKIT_QA_ANDROID_POOL_BASE_PORT")
        qa.listen_on(self.root / "proc", *range(5554, 5584))
        self.pool_dir.mkdir()
        stale = "owner_pid=999999999\nserial=emulator-5580\nstate_dir=/dead/.qa\n"
        (self.pool_dir / "slot-0.lease").write_text(stale)
        start = self.start_in_project("project-a", BAUKIT_QA_ANDROID_EMULATORS="2")
        self.assertEqual(start.returncode, 1, start.stderr)
        self.assertIn("no free emulator port pair", start.stderr)
        self.assertEqual((self.pool_dir / "slot-0.lease").read_text(), stale)
        self.assertFalse((self.pool_dir / "slot-1.lease").exists())

    def test_two_starts_at_the_same_time_pick_different_port_pairs(self):
        self.environment.pop("BAUKIT_QA_ANDROID_POOL_BASE_PORT")
        projects = ("project-a", "project-b")
        with concurrent.futures.ThreadPoolExecutor() as executor:
            starts = list(executor.map(self.start_in_project, projects))
        for start in starts:
            self.assertEqual(start.returncode, 0, start.stderr)
        self.assertEqual(
            {self.serial_of(project) for project in projects}, {"emulator-5584", "emulator-5582"}
        )

    def test_the_adb_port_scan_ends_below_the_registry_mirrors(self):
        mirror_ports = re.findall(r"^  \S+=https://\S+=(\d+)$", REGISTRY_MIRRORS.read_text(), re.M)
        self.assertTrue(mirror_ports)
        for script in ADB_SCAN_SCRIPTS:
            with self.subTest(script=script.name):
                limit = re.search(r"ADB_LOCAL_TRANSPORT_MAX_PORT=(\d+)", script.read_text())
                self.assertLess(int(limit[1]), min(map(int, mirror_ports)))

    def test_an_emulator_that_dies_before_boot_reports_its_signal_and_log(self):
        self.executable(self.sdk / "emulator/emulator", 'echo "loading snapshot"\nexit 139\n')
        start = self.run_script("android-env.sh", "start")
        self.assertEqual(start.returncode, 1, start.stderr)
        self.assertIn("emulator-5700 exited with status 139 (SIGSEGV)", start.stderr)
        self.assertIn("\nloading snapshot\n", start.stderr)

    def test_a_snapshot_that_kills_the_emulator_is_replaced_by_a_cold_boot(self):
        crash = '[[ -z "$snapshot" || ! -e "$POOL_STATE/broken" ]] || exit 134\n'
        launched = "printf '%s' \"$avd\""
        emulator = WARM_POOL_EMULATOR.replace(launched, crash + launched)
        self.executable(self.sdk / "emulator/emulator", emulator)
        self.assertEqual(self.run_script("android-env.sh", "start").returncode, 0)
        self.assertEqual(self.run_script("android-env.sh", "stop").returncode, 0)
        (self.pool_state / "running-emulator-5700").unlink()
        (self.pool_state / "broken").touch()
        self.events.unlink()

        repaired = self.run_script("android-env.sh", "start")

        self.assertEqual(repaired.returncode, 0, repaired.stderr)
        self.assertIn(
            "emulator-5700 did not get ready from snapshot baukit-clean-", repaired.stderr
        )
        self.assertIn("exited with status 134 (SIGABRT)", repaired.stderr)
        launches = [event for event in self.events_list() if event.startswith("emulator ")]
        self.assertEqual([event.endswith("snapshot=") for event in launches], [False, True])
        self.assertEqual(sum("snapshot save" in event for event in self.events_list()), 1)
        self.assertEqual(len(list((self.root / "avd").glob("*/*.ready"))), 1)

    def test_a_snapshot_that_the_emulator_refuses_is_replaced(self):
        launched = "printf '%s' \"$avd\""
        refusal = f"""
if [[ -n "$snapshot" && -e "$POOL_STATE/refuse" ]]; then
{qa.REFUSED_SNAPSHOT}
fi
"""
        emulator = WARM_POOL_EMULATOR.replace(launched, refusal + launched)
        self.executable(self.sdk / "emulator/emulator", emulator)

        def start():
            self.events.unlink(missing_ok=True)
            result = self.run_script("android-env.sh", "start")
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(self.run_script("android-env.sh", "stop").returncode, 0)
            qa.end_process(int((self.pool_dir / "slot-0.pid").read_text()))
            (self.pool_state / "running-emulator-5700").unlink(missing_ok=True)
            (self.pool_dir / "slot-0.snapshot").unlink(missing_ok=True)
            events = self.events_list()
            saved = sum("snapshot save" in event for event in events)
            launches = [event for event in events if event.startswith("emulator ")]
            return [not event.endswith("snapshot=") for event in launches], saved, result.stderr

        self.assertEqual(start()[:2], ([False], 1))
        (self.pool_state / "refuse").touch()
        launches, saved, errors = start()
        self.assertEqual((launches, saved), ([True], 1))
        self.assertIn("(different AVD configuration) and booted from scratch", errors)
        (self.pool_state / "refuse").unlink()
        self.assertEqual(start()[:2], ([True], 0))

    def test_a_warm_emulator_whose_system_ui_does_not_answer_is_rebooted(self):
        self.assertEqual(self.run_script("android-env.sh", "start").returncode, 0)
        self.assertEqual(self.run_script("android-env.sh", "stop").returncode, 0)
        (self.pool_state / "stuck-emulator-5700").touch()
        second = self.run_script("android-env.sh", "start")
        self.assertEqual(second.returncode, 0, second.stderr)
        self.assertIn("is not ready; booting fresh", second.stderr)

    def test_a_snapshot_emulator_that_dies_during_a_run_loses_its_snapshot(self):
        def ready_marks():
            return len(list((self.root / "avd").glob("baukit-pool-0-*.avd/*.ready")))

        pid_file = self.pool_dir / "slot-0.pid"
        self.assertEqual(self.run_script("android-env.sh", "start").returncode, 0)
        self.assertEqual(self.run_script("android-env.sh", "stop").returncode, 0)
        qa.end_process(int(pid_file.read_text()))
        (self.pool_state / "running-emulator-5700").unlink(missing_ok=True)
        loaded = self.run_script("android-env.sh", "start")
        self.assertEqual(loaded.returncode, 0, loaded.stderr)
        self.assertNotIn("ended by itself", loaded.stderr)
        self.assertEqual(ready_marks(), 1)
        qa.end_process(int(pid_file.read_text()))
        (self.pool_state / "running-emulator-5700").unlink(missing_ok=True)

        stop = self.run_script("android-env.sh", "stop")

        self.assertEqual(stop.returncode, 0, stop.stderr)
        self.assertIn(
            "ended by itself; the next boot is cold and saves a new snapshot", stop.stderr
        )
        self.assertEqual(ready_marks(), 0)
        self.events.unlink()
        self.assertEqual(self.run_script("android-env.sh", "start").returncode, 0)
        launches = [event for event in self.events_list() if event.startswith("emulator ")]
        self.assertEqual([event.endswith("snapshot=") for event in launches], [True])

    def test_warm_pool_is_default_locally_and_disabled_in_ci(self):
        env_no_port = {
            k: v for k, v in self.environment.items() if k != "BAUKIT_QA_ANDROID_POOL_BASE_PORT"
        }
        local = self.run_script("android-env.sh", "start")
        self.assertEqual(local.returncode, 0, local.stderr)
        self.assertEqual((self.state / "android-serial").read_text().strip(), "emulator-5700")
        self.assertTrue((self.pool_dir / "slot-0.lease").is_file())
        stop = self.run_script("android-env.sh", "stop")
        self.assertEqual(stop.returncode, 0, stop.stderr)
        self.assertFalse((self.pool_dir / "slot-0.lease").exists())

        (self.pool_state / "running-emulator-5700").unlink()
        shutil.rmtree(self.pool_dir)
        self.events.unlink()
        self.environment.pop("BAUKIT_QA_ANDROID_POOL_BASE_PORT", None)
        default_port = self.run_script("android-env.sh", "start")
        self.assertEqual(default_port.returncode, 0, default_port.stderr)
        self.assertEqual((self.state / "android-serial").read_text().strip(), "emulator-5584")
        self.assertEqual(self.run_script("android-env.sh", "stop").returncode, 0)
        self.environment.update(env_no_port)
        self.environment["BAUKIT_QA_ANDROID_POOL_BASE_PORT"] = "5700"

        self.events.unlink()
        ci_run = self.run_script("android-env.sh", "boot", CI="true")
        self.assertEqual(ci_run.returncode, 0, ci_run.stderr)
        self.assertFalse((self.state / "android-pool-leases").exists())
        self.assertNotIn("baukit-pool-0", self.events.read_text())

    def test_cold_boot_saves_snapshot_and_next_project_reuses_warm_emulator(self):
        state_a = self.root / "project-a/.qa"
        state_b = self.root / "project-b/.qa"

        start_a = self.run_script(
            "android-env.sh",
            "start",
            BAUKIT_QA_STATE_DIR=str(state_a),
            BAUKIT_QA_APP_ID="dev.baukit.alpha",
        )
        self.assertEqual(start_a.returncode, 0, start_a.stderr)
        self.assertIn("cold-booting warm pool emulator emulator-5700", start_a.stdout)
        self.assertIn("saved warm pool golden snapshot", start_a.stdout)
        self.assertEqual((state_a / "android-serial").read_text().strip(), "emulator-5700")
        events_a = self.events_list()
        self.assertEqual(sum(1 for e in events_a if e.startswith("emulator ")), 1)

        stop_a = self.run_script(
            "android-env.sh",
            "stop",
            BAUKIT_QA_STATE_DIR=str(state_a),
            BAUKIT_QA_APP_ID="dev.baukit.alpha",
        )
        self.assertEqual(stop_a.returncode, 0, stop_a.stderr)
        stop_events = self.events_list()[len(events_a) :]
        self.assertIn("adb -s emulator-5700 shell pm clear dev.baukit.alpha", stop_events)
        self.assertIn("adb -s emulator-5700 uninstall dev.baukit.alpha", stop_events)
        self.assertIn("adb -s emulator-5700 reverse --remove-all", stop_events)
        self.assertFalse(any("emu kill" in e for e in stop_events))
        self.assertFalse((self.pool_dir / "slot-0.lease").exists())

        self.events.unlink()
        start_b = self.run_script(
            "android-env.sh",
            "start",
            BAUKIT_QA_STATE_DIR=str(state_b),
            BAUKIT_QA_APP_ID="dev.baukit.beta",
        )
        self.assertEqual(start_b.returncode, 0, start_b.stderr)
        self.assertIn("reusing warm pool emulator emulator-5700", start_b.stdout)
        self.assertFalse(any(e.startswith("emulator ") for e in self.events_list()))

    def test_a_refused_snapshot_save_fails_the_start_and_leaves_no_ready_mark(self):
        start = self.run_script("android-env.sh", "start", FAILURE="snapshot-save")
        self.assertNotEqual(start.returncode, 0, start.stdout)
        self.assertIn("KO: Device does not support snapshots", start.stderr)
        self.assertEqual(list((self.root / "avd").glob("*/*.ready")), [])

    def test_changed_guest_settings_reboot_a_warm_emulator_into_its_own_snapshot(self):
        for settings, boots in (
            ({}, True),
            ({}, False),
            ({"BAUKIT_QA_ANDROID_MEMORY_MB": "3072"}, True),
            ({"BAUKIT_QA_ANDROID_MEMORY_MB": "3072"}, False),
            ({"BAUKIT_QA_ANDROID_CORES": "3"}, True),
        ):
            with self.subTest(settings=settings):
                self.events.unlink(missing_ok=True)
                start = self.run_script("android-env.sh", "start", **settings)
                self.assertEqual(start.returncode, 0, start.stderr)
                saves = [event for event in self.events_list() if "snapshot save" in event]
                self.assertEqual(len(saves), int(boots))
                self.assertEqual(self.run_script("android-env.sh", "stop").returncode, 0)

    def test_unhealthy_warm_emulator_is_rebooted_from_golden_snapshot(self):
        first = self.run_script("android-env.sh", "start")
        self.assertEqual(first.returncode, 0, first.stderr)
        self.assertEqual(self.run_script("android-env.sh", "stop").returncode, 0)

        (self.pool_state / "unhealthy-emulator-5700").touch()
        self.events.unlink()
        second = self.run_script("android-env.sh", "start")
        self.assertEqual(second.returncode, 0, second.stderr)
        self.assertIn("is not ready; booting fresh", second.stderr)
        self.assertIn("from snapshot baukit-clean-", second.stdout)
        launches = [e for e in self.events_list() if e.startswith("emulator ")]
        self.assertEqual(len(launches), 1)
        self.assertIn("snapshot=baukit-clean-", launches[0])

    def test_stale_lease_from_dead_pid_or_expired_ttl_is_recovered(self):
        self.assertEqual(self.run_script("android-env.sh", "start").returncode, 0)
        self.assertEqual(self.run_script("android-env.sh", "stop").returncode, 0)
        self.events.unlink()
        lease_path = self.pool_dir / "slot-0.lease"

        lease_path.write_text(
            "owner_pid=999999999\n"
            f"claimed_at={int(time.time())}\n"
            "ttl=3600\n"
            "serial=emulator-5700\n"
            "avd=baukit-pool-0\n"
            "app_id=dev.baukit.crashed\n"
            "state_dir=/tmp/dead-project/.qa\n"
        )
        recovered = self.run_script("android-env.sh", "start")
        self.assertEqual(recovered.returncode, 0, recovered.stderr)
        self.assertIn("recovering stale warm-pool lease on slot 0", recovered.stderr)
        self.assertIn("adb -s emulator-5700 shell pm clear dev.baukit.crashed", self.events_list())
        self.assertIn("adb -s emulator-5700 uninstall dev.baukit.crashed", self.events_list())
        self.assertEqual(self.run_script("android-env.sh", "stop").returncode, 0)

        self.events.unlink()
        lease_path.write_text(
            f"owner_pid={os.getpid()}\n"
            f"claimed_at={int(time.time()) - 7200}\n"
            "ttl=60\n"
            "serial=emulator-5700\n"
            "avd=baukit-pool-0\n"
            "app_id=dev.baukit.expired\n"
            "state_dir=/tmp/expired-project/.qa\n"
        )
        recovered_ttl = self.run_script("android-env.sh", "start")
        self.assertEqual(recovered_ttl.returncode, 0, recovered_ttl.stderr)
        self.assertIn("recovering stale warm-pool lease on slot 0", recovered_ttl.stderr)
        self.assertIn("adb -s emulator-5700 uninstall dev.baukit.expired", self.events_list())

    def test_the_first_boot_of_a_slot_deletes_stale_snapshot_tags(self):
        start = self.run_script("android-env.sh", "start")
        self.assertEqual(start.returncode, 0, start.stderr)
        self.assertNotIn("unbound variable", start.stderr)
        self.assertIn("deleted stale qcow2 snapshot tag baukit-clean-0123456789ab", start.stdout)
        self.assertIn(
            "adb -s emulator-5700 emu avd snapshot delete baukit-clean-0123456789ab",
            self.events_list(),
        )

    def test_a_failed_snapshot_cleanup_fails_the_boot(self):
        boot = self.run_script("android-env.sh", "boot", FAILURE="snapshot-list")
        self.assertNotEqual(boot.returncode, 0)
        self.assertNotIn("Android emulators booted", boot.stdout)
        self.assertFalse((self.pool_dir / "slot-0.lease").exists())

    def test_failed_start_releases_warm_pool_lease_via_trap(self):
        failed = self.run_script("android-env.sh", "start", FAILURE="install")
        self.assertEqual(failed.returncode, 18, failed.stderr)
        self.assertFalse((self.pool_dir / "slot-0.lease").exists())
        self.assertFalse((self.state / "android-pool-leases").exists())

        next_run = self.run_script("android-env.sh", "start")
        self.assertEqual(next_run.returncode, 0, next_run.stderr)

    def test_the_pool_leases_each_slot_once(self):
        for project, serial in (("project-a", "emulator-5700"), ("project-b", "emulator-5702")):
            start = self.start_in_project(project)
            self.assertEqual(start.returncode, 0, start.stderr)
            self.assertEqual(self.serial_of(project), serial)

        third = self.start_in_project("project-c", BAUKIT_QA_ANDROID_POOL_WAIT_SECONDS="0")
        self.assertEqual(third.returncode, 3, third.stderr)
        self.assertIn("had no 1 free slot(s) of 2", third.stderr)

    def test_a_start_with_two_emulators_boots_and_releases_both(self):
        serials = ["emulator-5700", "emulator-5702"]
        for _ in range(2):
            start = self.run_script(
                "android-env.sh",
                "start",
                BAUKIT_QA_ANDROID_EMULATORS="2",
                BAUKIT_QA_ANDROID_POOL_IDLE_TTL_SECONDS="120",
            )
            self.assertEqual(start.returncode, 0, start.stderr)
            running = sorted(path.name for path in self.pool_state.glob("running-*"))
            self.assertEqual(running, [f"running-{serial}" for serial in serials])
            self.assertEqual(len(list(self.pool_dir.glob("slot-*.lease"))), 2)

            stop = self.run_script("android-env.sh", "stop")
            self.assertEqual(stop.returncode, 0, stop.stderr)
            self.assertIn(f"released warm pool emulator(s) {' '.join(serials)}", stop.stdout)
            self.assertEqual(list(self.pool_dir.glob("slot-*.lease")), [])

    def test_extra_slots_copy_the_snapshot_of_the_first_slot(self):
        for prepared in (False, True):
            with self.subTest(first_slot_has_a_snapshot=prepared):
                shutil.rmtree(self.pool_dir, ignore_errors=True)
                for avd in (self.root / "avd").glob("baukit-pool-*.avd"):
                    shutil.rmtree(avd)
                for emulator in self.pool_state.iterdir():
                    emulator.unlink()
                if prepared:
                    self.assertEqual(self.run_script("android-env.sh", "start").returncode, 0)
                    self.assertEqual(self.run_script("android-env.sh", "stop").returncode, 0)
                self.events.unlink(missing_ok=True)
                start = self.run_script("android-env.sh", "start", BAUKIT_QA_ANDROID_EMULATORS="2")
                self.assertEqual(start.returncode, 0, start.stderr)
                launches = [e for e in self.events_list() if e.startswith("emulator ")]
                cold = [launch for launch in launches if launch.endswith("snapshot=")]
                self.assertEqual(len(cold), 0 if prepared else 1, launches)
                self.assertEqual(
                    [launch.partition("port=")[2].split()[0] for launch in launches[len(cold) :]],
                    ["5700", "5702"],
                )
                self.assertEqual(self.run_script("android-env.sh", "stop").returncode, 0)

    def test_a_released_emulator_that_is_offline_is_stopped(self):
        self.assertEqual(self.run_script("android-env.sh", "start").returncode, 0)
        (self.pool_state / "unhealthy-emulator-5700").touch()
        stop = self.run_script("android-env.sh", "stop")
        self.assertEqual(stop.returncode, 0, stop.stderr)
        self.assertFalse((self.pool_state / "running-emulator-5700").exists())

    def test_environment_fingerprint_mismatch_reboots_and_gate_cores_cap_warm_pool(self):
        first = self.run_script("android-env.sh", "start", BAUKIT_QA_ANDROID_WIFI="0")
        self.assertEqual(first.returncode, 0, first.stderr)
        self.assertEqual(self.run_script("android-env.sh", "stop").returncode, 0)

        self.events.unlink()
        wifi_run = self.run_script("android-env.sh", "start", BAUKIT_QA_ANDROID_WIFI="1")
        self.assertEqual(wifi_run.returncode, 0, wifi_run.stderr)
        self.assertIn("is not ready; booting fresh", wifi_run.stderr)
        self.assertTrue(any(e.startswith("emulator ") for e in self.events_list()))
        self.assertEqual(self.run_script("android-env.sh", "stop").returncode, 0)

        capped = self.run_script(
            "android-env.sh",
            "boot",
            BAUKIT_QA_ANDROID_EMULATORS="2",
            BAUKIT_GATE_EMULATOR_CORES_GRANTED="2",
        )
        self.assertEqual(capped.returncode, 0, capped.stderr)
        self.assertEqual(
            (self.state / "android-serial").read_text().splitlines(),
            ["emulator-5700"],
        )
        self.assertEqual(self.run_script("android-env.sh", "stop").returncode, 0)

    def test_idle_reaper_shuts_down_expired_slot_while_keeping_snapshot(self):
        first = self.run_script(
            "android-env.sh", "start", BAUKIT_QA_ANDROID_POOL_IDLE_TTL_SECONDS="1"
        )
        self.assertEqual(first.returncode, 0, first.stderr)
        stop = self.run_script(
            "android-env.sh", "stop", BAUKIT_QA_ANDROID_POOL_IDLE_TTL_SECONDS="1"
        )
        self.assertEqual(stop.returncode, 0, stop.stderr)
        self.await_reaped(self.pool_state / "running-emulator-5700")
        self.assertTrue(list((self.root / "avd").glob("baukit-pool-0-*.avd/baukit-clean-*.ready")))

    def test_the_idle_reaper_waits_for_the_emulators_of_another_project(self):
        running = self.pool_state / "running-emulator-5700"
        idle = {"BAUKIT_QA_ANDROID_POOL_IDLE_TTL_SECONDS": "1"}
        self.assertEqual(self.run_script("android-env.sh", "start", **idle).returncode, 0)
        self.assertEqual(self.run_script("android-env.sh", "stop", **idle).returncode, 0)
        with self.host_lock.open("a") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            time.sleep(3)
            self.assertTrue(running.exists())
        self.await_reaped(running)

    def await_reaped(self, running):
        """The reaper calls adb after the emulator ended and releases the host lock at its end."""
        deadline = time.monotonic() + 10
        while running.exists():
            self.assertLess(time.monotonic(), deadline)
            time.sleep(0.1)
        with self.host_lock.open("a") as lock:
            while True:
                try:
                    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    break
                except BlockingIOError:
                    self.assertLess(time.monotonic(), deadline + 10)
                    time.sleep(0.1)

    def test_invalid_warm_pool_settings_exit_2(self):
        for variable, value in (
            ("BAUKIT_QA_ANDROID_WARM_POOL", "maybe"),
            ("BAUKIT_QA_ANDROID_POOL_SIZE", "0"),
            ("BAUKIT_QA_ANDROID_POOL_LEASE_TTL_SECONDS", "0"),
            ("BAUKIT_QA_ANDROID_POOL_WAIT_SECONDS", "-1"),
            ("BAUKIT_QA_ANDROID_POOL_IDLE_TTL_SECONDS", "-1"),
        ):
            with self.subTest(variable=variable, value=value):
                result = self.run_script("android-env.sh", "start", **{variable: value})
                self.assertEqual(result.returncode, 2, result.stderr)


def fake_token(issuer, username="test"):
    """Names the address the caller used as issuer, as Keycloak does without KC_HOSTNAME."""
    claims = json.dumps({"iss": issuer, "preferred_username": username}).encode()
    return f"qa.{base64.urlsafe_b64encode(claims).decode().rstrip('=')}.signature"


class _FakeOidcHandler(http.server.BaseHTTPRequestHandler):
    def log_message(self, format, *args):
        return

    def do_GET(self):
        parsed = urllib.parse.urlsplit(self.path)
        host = f"http://{self.headers['Host']}"
        if parsed.path == "/realms/test/.well-known/openid-configuration":
            body = json.dumps(
                {
                    "authorization_endpoint": f"{host}/realms/test/auth",
                    "token_endpoint": f"{host}/realms/test/token",
                }
            ).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            self.wfile.write(body)
            return
        if parsed.path == "/realms/test/auth":
            params = urllib.parse.parse_qs(parsed.query)
            state = params.get("state", [""])[0]
            redirect = params.get("redirect_uri", [""])[0]
            html_body = (
                f'<form id="kc-form-login" action="/realms/test/login" method="post">'
                f'<input type="hidden" name="state" value="{state}"/>'
                f'<input type="hidden" name="redirect_uri" value="{redirect}"/>'
                f"</form>"
            ).encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.end_headers()
            self.wfile.write(html_body)
            return
        self.send_response(404)
        self.end_headers()

    def do_POST(self):
        length = int(self.headers.get("Content-Length", "0"))
        fields = urllib.parse.parse_qs(self.rfile.read(length).decode())
        if self.path == "/realms/test/login":
            state = fields.get("state", [""])[0]
            redirect = fields.get("redirect_uri", [""])[0]
            self.send_response(302)
            code = fields.get("username", [""])[0]
            self.send_header("Location", f"{redirect}?code={code}&state={state}")
            self.end_headers()
            return
        if self.path == "/realms/test/token":
            issuer = f"http://{self.headers['Host']}/realms/test"
            token = fake_token(issuer, fields.get("code", [""])[0])
            body = json.dumps({"access_token": token, "expires_in": 240}).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            self.wfile.write(body)
            return
        self.send_response(404)
        self.end_headers()


class _ShortLivedTokens(_FakeOidcHandler):
    """An issuer whose clock moves only when a flow ends, by more than one token lifespan."""

    LIFESPAN = 3

    def do_POST(self):
        if self.path == "/realms/test/login":
            super().do_POST()
            return
        fields = urllib.parse.parse_qs(
            self.rfile.read(int(self.headers["Content-Length"])).decode()
        )
        clock = self.server.clock
        if self.path == "/realms/test/token":
            user = fields["code"][0]
            token = f"{user}.{clock['now'] + self.LIFESPAN}.{secrets.token_hex(4)}"
            status, body = 200, {"access_token": token, "expires_in": self.LIFESPAN}
        else:
            user, expires_at, _ = fields["token"][0].split(".")
            status, body = (200 if clock["now"] < int(expires_at) else 401), {}
            self.server.sign_ins.append((user, status))
            clock["now"] += self.LIFESPAN
        self.send_response(status)
        self.end_headers()
        self.wfile.write(json.dumps(body).encode())


class MaestroSessionBootstrapTests(unittest.TestCase):
    def setUp(self):
        qa.AndroidQaTests.setUp(self)
        (self.scripts / "run-maestro.sh").write_text(
            qa.render(
                (qa.TEMPLATES / "scripts/qa/run-maestro.sh").read_text(),
                True,
                auth_enabled=True,
                auth_oidc=True,
            )
        )
        self.owned()
        flows = self.mobile / ".maestro"
        flows.mkdir()
        (flows / "consent.yaml").write_text("appId: ${APP_ID}\n---\n- launchApp\n")
        self.executable(self.tools / "maestro", 'printf "%s\\n" "$*" > "$MAESTRO_ARGS"\n')
        self.maestro_args = self.root / "maestro-args"
        self.environment["MAESTRO_ARGS"] = str(self.maestro_args)
        self.environment.pop("QA_SESSION_ACCESS_TOKEN", None)
        self.environment.pop("BAUKIT_QA_SESSION_BOOTSTRAP", None)

    executable = qa.AndroidQaTests.executable
    owned = qa.AndroidQaTests.owned
    run_script = qa.AndroidQaTests.run_script

    def start_oidc_server(self, handler=_FakeOidcHandler):
        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        self.server = server
        return server.server_port

    def sign_ins_of_flows_that_outlast_a_token(self, *flows, hooks=""):
        """Runs the flows. Each one signs in with its token and takes a token lifespan."""
        port = self.start_oidc_server(_ShortLivedTokens)
        self.server.clock = {"now": 0}
        self.server.sign_ins = []
        (self.mobile / ".maestro/consent.yaml").unlink()
        for flow in flows:
            (self.mobile / ".maestro" / flow).write_text("appId: test\n---\n- launchApp\n")
        if hooks:
            (self.scripts / "local.sh").write_text(hooks)
        self.executable(
            self.tools / "maestro",
            'python3 - "$BAUKIT_QA_KEYCLOAK_PORT" "$*" <<\'PY\'\n'
            "import re, sys, urllib.request\n"
            "token = re.search('QA_SESSION_ACCESS_TOKEN=([^ ]+)', sys.argv[2])[1]\n"
            "urllib.request.urlopen(\n"
            "    f'http://127.0.0.1:{sys.argv[1]}/sign-in', f'token={token}'.encode()\n"
            ")\n"
            "PY\n",
        )
        result = self.run_script("run-maestro.sh", "android", BAUKIT_QA_KEYCLOAK_PORT=str(port))
        self.assertEqual(result.returncode, 0, result.stderr)
        return self.server.sign_ins

    def test_every_flow_on_one_device_signs_in_with_a_token_that_is_still_valid(self):
        self.assertEqual(
            self.sign_ins_of_flows_that_outlast_a_token("a.yaml", "b.yaml", "c.yaml"),
            [("test", 200)] * 3,
        )

    def test_hooked_flows_keep_the_user_of_their_hook_with_every_new_token(self):
        self.assertEqual(
            self.sign_ins_of_flows_that_outlast_a_token(
                "a.yaml",
                "b.yaml",
                hooks="qa_maestro_flows() { printf '.maestro/%s.yaml\\n' a b; }\n"
                "qa_maestro_env() { BAUKIT_QA_USERNAME=second prepare_qa_session_bootstrap; }\n",
            ),
            [("second", 200)] * 2,
        )

    def test_flows_that_share_an_emulator_in_a_sharded_run_get_a_token_each(self):
        (self.state / "android-serial").write_text("emulator-5556\nemulator-5558\n")
        self.executable(self.tools / "maestro", 'echo "$*" >> "$MAESTRO_ARGS"\n')
        for flow in ("d", "e", "f"):
            (self.mobile / f".maestro/{flow}.yaml").write_text("appId: test\n---\n- launchApp\n")
        port = self.start_oidc_server(_ShortLivedTokens)
        self.server.clock = {"now": 0}

        result = self.run_script("run-maestro.sh", "android", BAUKIT_QA_KEYCLOAK_PORT=str(port))

        self.assertEqual(result.returncode, 0, result.stderr)
        runs = self.maestro_args.read_text()
        tokens = re.findall(r"QA_SESSION_ACCESS_TOKEN=(\S+)", runs)
        self.assertEqual((len(tokens), len(set(tokens))), (4, 4), runs)

    def test_a_given_token_that_expired_fails_before_the_flow_and_is_named(self):
        def given(expires_at):
            claims = base64.urlsafe_b64encode(json.dumps({"exp": expires_at}).encode()).decode()
            return f"e30.{claims.rstrip('=')}.signature"

        expired = given(int(time.time()) - 60)
        result = self.run_script("run-maestro.sh", "android", QA_SESSION_ACCESS_TOKEN=expired)
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertRegex(
            result.stderr,
            r"the token in QA_SESSION_ACCESS_TOKEN expired \d+ s ago, .* consent\.yaml with 401",
        )
        self.assertNotIn(expired, result.stdout + result.stderr)
        self.assertFalse(self.maestro_args.exists())

        for usable in (given(int(time.time()) + 600), "opaque"):
            with self.subTest(usable=usable):
                result = self.run_script(
                    "run-maestro.sh", "android", QA_SESSION_ACCESS_TOKEN=usable
                )
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn(f"QA_SESSION_ACCESS_TOKEN={usable} ", self.maestro_args.read_text())

    def test_mints_pkce_token_for_the_issuer_of_the_backend_without_logging_it(self):
        port = self.start_oidc_server()
        result = self.run_script(
            "run-maestro.sh",
            "android",
            BAUKIT_QA_KEYCLOAK_PORT=str(port),
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        args = self.maestro_args.read_text()
        token = fake_token(f"http://localhost:{port}/realms/test")
        self.assertIn("--env QA_SESSION_BOOTSTRAP=1", args)
        self.assertIn(f"--env QA_SESSION_ACCESS_TOKEN={token}", args)
        self.assertIn("--env QA_SESSION_EXPIRES_IN=240", args)
        self.assertNotIn(token, result.stdout)
        self.assertNotIn(token, result.stderr)

    def test_the_documented_hook_gives_every_shard_a_session_of_its_own_user(self):
        example = (qa.TEMPLATES / "scripts/qa/local.sh.example").read_text()
        hook = example[example.index("# qa_maestro_env() {") :].split("\n# }\n")[0] + "\n# }\n"
        (self.scripts / "local.sh").write_text(re.sub(r"^# ", "", hook, flags=re.MULTILINE))
        (self.mobile / ".maestro/other.yaml").write_text("appId: ${APP_ID}\n---\n- launchApp\n")
        (self.state / "android-serial").write_text("emulator-5556\nemulator-5558\n")
        self.executable(self.tools / "maestro", 'printf "%s\\n" "$*" >> "$MAESTRO_ARGS"\n')
        port = self.start_oidc_server()

        result = self.run_script("run-maestro.sh", "android", BAUKIT_QA_KEYCLOAK_PORT=str(port))

        self.assertEqual(result.returncode, 0, result.stderr)
        issuer = f"http://localhost:{port}/realms/test"
        runs = self.maestro_args.read_text().splitlines()
        self.assertEqual(len(runs), 2, runs)
        for shard, username in (("1", "test"), ("2", "test-2")):
            [run] = [run for run in runs if f"--env BAUKIT_QA_SHARD_ID={shard} " in run]
            self.assertIn(f"QA_SESSION_ACCESS_TOKEN={fake_token(issuer, username)} ", run)

    def test_falls_back_to_ui_sign_in_when_keycloak_is_unreachable_or_disabled(self):
        fallback = self.run_script("run-maestro.sh", "android", BAUKIT_QA_KEYCLOAK_PORT="1")
        self.assertEqual(fallback.returncode, 0, fallback.stderr)
        self.assertIn("consent.yaml signs in through the login page", fallback.stderr)
        self.assertIn("--env QA_SESSION_BOOTSTRAP=0", self.maestro_args.read_text())
        self.assertNotIn("QA_SESSION_ACCESS_TOKEN", self.maestro_args.read_text())

        ignored_env = {
            "BAUKIT_QA_SESSION_BOOTSTRAP": "0",
            "QA_SESSION_ACCESS_TOKEN": "should-not-be-passed",
        }
        disabled = self.run_script("run-maestro.sh", "android", **ignored_env)
        self.assertEqual(disabled.returncode, 0, disabled.stderr)
        self.assertIn("--env QA_SESSION_BOOTSTRAP=0", self.maestro_args.read_text())
        self.assertNotIn("should-not-be-passed", self.maestro_args.read_text())

        invalid = self.run_script("run-maestro.sh", "android", BAUKIT_QA_SESSION_BOOTSTRAP="yes")
        self.assertEqual(invalid.returncode, 2)


if __name__ == "__main__":
    unittest.main()
