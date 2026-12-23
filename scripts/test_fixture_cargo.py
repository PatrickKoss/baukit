import os
import shutil
import stat
import tempfile
import unittest
from pathlib import Path

from process_runner import run_process, start_process

SCRIPT = Path(__file__).resolve().parent / "fixture-cargo.sh"


class FixtureBuildDirTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root)
        (self.root / "scripts").mkdir()
        shutil.copy(SCRIPT, self.root / "scripts/fixture-cargo.sh")
        (self.root / "rust").mkdir()
        self.lock = self.root / "rust/Cargo.lock"
        self.lock.write_text("version = 4\n")
        self.build = self.root / ".generated-fixture/target/flavors"
        self.compiled = self.build / "debug/deps/libdependency.rlib"

    def prepare(self, environment=None):
        run_process(
            ["bash", "-c", ". scripts/fixture-cargo.sh && prepare_fixture_build_dir"],
            cwd=self.root,
            env=environment,
            check=True,
            capture_output=True,
        )

    def compile_dependency(self):
        self.compiled.parent.mkdir(parents=True, exist_ok=True)
        self.compiled.write_text("compiled")

    def clean_env(self, *drop, **extra):
        dropped = {"RUSTC_WRAPPER", "CARGO_INCREMENTAL", "SCCACHE_BASEDIRS", *drop}
        environment = {k: v for k, v in os.environ.items() if k not in dropped}
        environment.update(extra)
        return environment

    def path_without_sccache(self):
        dirs = []
        for entry in os.environ.get("PATH", "").split(os.pathsep):
            if entry and not (Path(entry) / "sccache").exists():
                dirs.append(entry)
        return os.pathsep.join(dirs)

    def fake_bin(self, *names):
        directory = self.root / "fake-bin"
        directory.mkdir(exist_ok=True)
        for name in names:
            executable = directory / name
            executable.write_text('#!/bin/sh\nexec "$@"\n')
            executable.chmod(0o755)
        return directory

    def test_keeps_compiled_dependencies_while_inputs_match(self):
        self.prepare()
        self.compile_dependency()
        self.prepare()
        self.assertTrue(self.compiled.exists())

    def test_clears_compiled_dependencies_when_the_lockfile_changes(self):
        self.prepare()
        self.compile_dependency()
        self.lock.write_text("version = 4\n# changed\n")
        self.prepare()
        self.assertFalse(self.compiled.exists())
        self.assertTrue((self.build / ".stamp").exists())

    def test_clears_read_only_dependencies_when_the_wrapper_changes(self):
        kache_env = self.clean_env(RUSTC_WRAPPER="kache")
        none_env = self.clean_env(RUSTC_WRAPPER="")
        self.prepare(kache_env)
        cache_entry = self.root / "kache-entry"
        cache_entry.write_text("cached")
        cache_entry.chmod(stat.S_IRUSR)
        self.compiled.parent.mkdir(parents=True, exist_ok=True)
        os.link(cache_entry, self.compiled)
        self.compiled.parent.chmod(stat.S_IRUSR | stat.S_IXUSR)
        self.prepare(none_env)
        self.assertFalse(self.compiled.exists())
        self.assertTrue((self.build / ".stamp").exists())
        self.assertEqual(stat.S_IMODE(cache_entry.stat().st_mode), stat.S_IRUSR)

    def test_fixture_cargo_points_cargo_at_the_shared_build_dir(self):
        output = run_process(
            [
                "bash",
                "-c",
                '. scripts/fixture-cargo.sh && cargo() { echo "$CARGO_BUILD_BUILD_DIR"; } '
                "&& fixture_cargo build",
            ],
            cwd=self.root,
            check=True,
            capture_output=True,
            text=True,
        ).stdout.strip()
        self.assertEqual(output, str(self.build.resolve()))

    def test_each_build_name_gets_its_own_build_dir(self):
        output = run_process(
            [
                "bash",
                "-c",
                '. scripts/fixture-cargo.sh && cargo() { echo "$CARGO_BUILD_BUILD_DIR"; } '
                "&& fixture_cargo build",
            ],
            cwd=self.root,
            env={**os.environ, "BAUKIT_FIXTURE_BUILD_NAME": "fixture-2"},
            check=True,
            capture_output=True,
            text=True,
        ).stdout.strip()
        self.assertEqual(output, str((self.root / ".generated-fixture/target/fixture-2").resolve()))

    def cargo_env_snapshot(self, environment):
        return run_process(
            [
                "bash",
                "-c",
                ". scripts/fixture-cargo.sh && cargo() { "
                'printf "<%s>|<%s>|<%s>" "${RUSTC_WRAPPER-unset}" '
                '"${CARGO_INCREMENTAL-unset}" "${SCCACHE_BASEDIRS-unset}"; '
                "} && fixture_cargo build",
            ],
            cwd=self.root,
            env=environment,
            check=True,
            capture_output=True,
            text=True,
        ).stdout.strip()

    def test_an_unset_wrapper_uses_sccache_when_installed_with_basedirs(self):
        bin_dir = self.fake_bin("sccache", "kache")
        environment = self.clean_env(PATH=f"{bin_dir}{os.pathsep}{self.path_without_sccache()}")
        self.assertEqual(
            self.cargo_env_snapshot(environment),
            f"<{bin_dir / 'sccache'}>|<0>|<{self.root.resolve()}>",
        )

    def test_an_unset_wrapper_preserves_caller_sccache_basedirs(self):
        bin_dir = self.fake_bin("sccache")
        environment = self.clean_env(
            PATH=f"{bin_dir}{os.pathsep}{self.path_without_sccache()}",
            SCCACHE_BASEDIRS="/custom/base",
        )
        self.assertEqual(
            self.cargo_env_snapshot(environment),
            f"<{bin_dir / 'sccache'}>|<0>|</custom/base>",
        )

    def test_an_unset_wrapper_without_sccache_pins_empty_and_skips_kache(self):
        bin_dir = self.fake_bin("kache")
        environment = self.clean_env(PATH=f"{bin_dir}{os.pathsep}{self.path_without_sccache()}")
        self.assertEqual(self.cargo_env_snapshot(environment), "<>|<unset>|<unset>")

    def test_an_explicit_empty_wrapper_beats_sccache_on_path(self):
        bin_dir = self.fake_bin("sccache")
        environment = self.clean_env(
            PATH=f"{bin_dir}{os.pathsep}{self.path_without_sccache()}",
            RUSTC_WRAPPER="",
        )
        self.assertEqual(self.cargo_env_snapshot(environment), "<>|<unset>|<unset>")

    def test_a_named_rustc_wrapper_stays(self):
        environment = self.clean_env(RUSTC_WRAPPER="sccache")
        self.assertEqual(
            self.cargo_env_snapshot(environment),
            f"<sccache>|<0>|<{self.root.resolve()}>",
        )


FLAVORS = ["clerk", "workos", "auth", "platform", "combined", "mcp", "web", "mobile", "backend"]
LANE = """
set -euo pipefail
. scripts/fixture-cargo.sh
for flavor in "$@"; do
    claim_fixture_flavor "$flavor" || continue
    echo "$flavor" >>"$RAN/$LANE"
    sleep 0.02
    [[ "$flavor" != "${FAIL:-}" ]]
done
"""
MKDIR_WITHOUT_EXCLUSIVE_CREATE = """#!/bin/sh
for target; do :; done
command -p mkdir "$@" 2>/dev/null || [ -d "$target" ]
"""


class FixtureQueueTests(unittest.TestCase):
    """Fixture lanes take flavors from one queue in the order the gate lists them."""

    def setUp(self):
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root)
        (self.root / "scripts").mkdir()
        shutil.copy(SCRIPT, self.root / "scripts/fixture-cargo.sh")
        self.ran = self.root / "ran"
        self.ran.mkdir()

    def lanes(self, count, queue, fail="", bin_dir=None):
        environment = {**os.environ, "RAN": str(self.ran), "FAIL": fail}
        environment.pop("BAUKIT_FIXTURE_QUEUE", None)
        if bin_dir:
            environment["PATH"] = f"{bin_dir}{os.pathsep}{os.environ['PATH']}"
        if queue:
            environment["BAUKIT_FIXTURE_QUEUE"] = str(self.root / "queue/run")
        lanes = [
            start_process(
                ["bash", "-c", LANE, "lane", *FLAVORS],
                cwd=self.root,
                env={**environment, "LANE": str(number)},
            )
            for number in range(count)
        ]
        return {str(number): lane.wait() for number, lane in enumerate(lanes)}

    def ran_by_lane(self):
        return {path.name: path.read_text().split() for path in self.ran.iterdir()}

    def test_every_flavor_runs_exactly_once_across_the_lanes(self):
        codes = self.lanes(3, queue=True)
        self.assertEqual(set(codes.values()), {0})
        ran = [flavor for flavors in self.ran_by_lane().values() for flavor in flavors]
        self.assertCountEqual(ran, FLAVORS)

    def test_a_failing_flavor_fails_its_lane_and_the_others_finish_the_queue(self):
        codes = self.lanes(3, queue=True, fail="platform")
        by_lane = self.ran_by_lane()
        failed = [lane for lane, flavors in by_lane.items() if flavors[-1:] == ["platform"]]
        self.assertEqual(len(failed), 1)
        self.assertNotEqual(codes[failed[0]], 0)
        self.assertEqual({codes[lane] for lane in codes if lane != failed[0]}, {0})
        ran = [flavor for flavors in by_lane.values() for flavor in flavors]
        self.assertCountEqual(ran, FLAVORS)

    def test_a_mkdir_that_accepts_an_existing_directory_claims_nothing_twice(self):
        fake = self.root / "bin/mkdir"
        fake.parent.mkdir()
        fake.write_text(MKDIR_WITHOUT_EXCLUSIVE_CREATE)
        fake.chmod(0o755)
        codes = self.lanes(3, queue=True, bin_dir=fake.parent)
        self.assertEqual(set(codes.values()), {0})
        ran = [flavor for flavors in self.ran_by_lane().values() for flavor in flavors]
        self.assertCountEqual(ran, FLAVORS)

    def test_without_a_queue_a_lane_runs_every_flavor(self):
        self.assertEqual(self.lanes(1, queue=False), {"0": 0})
        self.assertEqual(self.ran_by_lane(), {"0": FLAVORS})


if __name__ == "__main__":
    unittest.main()
