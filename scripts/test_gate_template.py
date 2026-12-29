import importlib.util
import re
import sys
import unittest
from pathlib import Path

from process_runner import run_process

REPOSITORY = Path(__file__).resolve().parents[1]
TEMPLATES = REPOSITORY / "templates/common"


def load_module(name):
    template_scripts = str(TEMPLATES / "__strict__/scripts")
    if template_scripts not in sys.path:
        sys.path.append(template_scripts)
    if name in sys.modules:
        return sys.modules[name]
    spec = importlib.util.spec_from_file_location(name, TEMPLATES / f"__strict__/scripts/{name}.py")
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


class BaukitCacheInputTests(unittest.TestCase):
    """Every path that --affected sends to a step is one of that step's cache inputs."""

    @classmethod
    def setUpClass(cls):
        cls.results = load_module("gate_results")
        cls.gate = load_module("gate")
        listing = run_process(
            ["sh", str(REPOSITORY / "scripts/ci-gate.sh"), "--list-steps"],
            capture_output=True,
            text=True,
            check=True,
        ).stdout
        cls.steps = cls.gate.parse_steps(listing)
        cls.settings = cls.gate.load_settings(REPOSITORY / "scripts/ci-gate.toml")
        cls.affected = cls.settings["quality"]["affected"]
        cls.shared = cls.gate.shared_paths(cls.settings)
        cls.inputs = cls.gate.input_map(cls.settings)
        cls.specs = {
            step.name: cls.results.StepSpec(step.name, step.mode, step.tokens) for step in cls.steps
        }

    def affected_steps(self, path):
        docs_only = self.gate.docs_only_paths(self.settings)
        selection = self.gate.select([path], self.affected, self.shared, docs_only)
        return {item.step.name for item in self.gate.plan(self.steps, selection)}

    def cache_steps(self, path):
        classes = self.results.classify([path], self.inputs)
        return {
            name for name, spec in self.specs.items() if self.results.step_inputs(spec, classes)
        }

    def test_affected_steps_always_see_the_path(self):
        paths = (
            "rust/crates/baukit-core/src/lib.rs",
            "rust/crates/baukit-sync/src/lib.rs",
            "rust/crates/baukit-auth/migrations/0001_init.sql",
            "rust/Cargo.toml",
            "cli/src/main.rs",
            "templates/common/__strict__/scripts/gate.py",
            "templates/backend/Dockerfile",
            "typescript/packages/events/src/index.ts",
            "typescript/packages/data-contracts/src/index.ts",
            "models/sync.tla",
            "docs/verification.md",
            "deploy/tools.toml",
            "examples/minimal-api/src/main.rs",
            "scripts/fuzz.sh",
            "unmatched-path.txt",
        )
        for path in paths:
            with self.subTest(path=path):
                missing = self.affected_steps(path) - self.cache_steps(path)
                self.assertEqual(missing, set())

    def test_every_tracked_path_reaches_its_affected_steps(self):
        tracked = run_process(
            ["git", "-C", str(REPOSITORY), "ls-files"], capture_output=True, text=True, check=True
        ).stdout.splitlines()
        classes = self.results.classify(tracked, self.inputs)
        inputs = {
            name: set(self.results.step_inputs(spec, classes)) for name, spec in self.specs.items()
        }
        for path in tracked:
            missing = {name for name in self.affected_steps(path) if path not in inputs[name]}
            self.assertEqual(missing, set(), path)

    def test_every_tracked_path_keys_only_the_steps_it_selects(self):
        tracked = run_process(
            ["git", "-C", str(REPOSITORY), "ls-files"], capture_output=True, text=True, check=True
        ).stdout.splitlines()
        for path in tracked:
            extra = self.cache_steps(path) - self.affected_steps(path)
            self.assertEqual(extra, set(), path)

    def test_a_docs_change_leaves_the_heavy_steps_alone(self):
        steps = self.cache_steps("docs/verification.md")
        self.assertNotIn("rust-tests", steps)
        self.assertNotIn("platform-e2e", steps)
        self.assertIn("rust-fmt", steps)


class EmulatorSettingTests(unittest.TestCase):
    """The gate withholds the emulator settings from every other step, so no other reads them."""

    EMULATOR_FILES = frozenset(
        {
            "android.sh",
            "android-adb.py",
            "android-broker.sh",
            "android-engine-apksim.sh",
            "android-engine-google.sh",
            "android-env.sh",
            "android-host-lock.py",
            "local.sh.example",
            "run-maestro-split.sh",
            "run-maestro.sh",
            "test_android.py",
        }
    )
    GATE_FILES = frozenset({"gate.py", "gate.test.py", "gate_keeper.py", "gate_locks.py"})
    LISTS = frozenset({"gate_results.py", "gate_results.test.py", "gate_remote.test.py"})

    def test_only_the_emulator_scripts_read_them(self):
        variables = load_module("gate_results").EMULATOR_VARIABLES
        known = self.EMULATOR_FILES | self.GATE_FILES | self.LISTS
        readers = []
        for path in (REPOSITORY / "templates").rglob("*"):
            if not path.is_file() or path.suffix in {".md", ".pyc"} or path.name in known:
                continue
            words = set(re.findall(r"\bBAUKIT_QA_\w+", path.read_text(errors="replace")))
            if path.name == "quality-gate.sh":
                words.discard("BAUKIT_QA_HEADLESS")
            if path.name == "Makefile":
                words.discard("BAUKIT_QA_ANDROID_ENGINE")
            readers.extend(f"{path.name}: {name}" for name in sorted(words & variables))
        self.assertEqual(readers, [])

    def test_every_listed_setting_is_read_by_an_emulator_script(self):
        scripts = REPOSITORY / "templates/mobile/mobile/scripts/qa"
        text = "".join((scripts / name).read_text() for name in self.EMULATOR_FILES)
        unread = load_module("gate_results").EMULATOR_VARIABLES - set(
            re.findall(r"\bBAUKIT_QA_\w+", text)
        )
        self.assertEqual(unread, set())


class BrowserWorkerCoreTests(unittest.TestCase):
    def test_the_gate_counts_the_cores_the_playwright_container_gets_per_worker(self):
        script = (REPOSITORY / "templates/web/web/scripts/playwright-image.sh").read_text("utf-8")
        cpus = re.findall(r"^cpus_per_worker=(\d+)$", script, re.MULTILINE)
        self.assertEqual(cpus, [str(load_module("gate").CORES_PER_BROWSER_WORKER)])


class BaukitCountedResourceTests(unittest.TestCase):
    def test_heavy_steps_lease_their_counted_resource(self):
        gate = load_module("gate")
        locks = load_module("gate_locks")
        settings = gate.load_settings(REPOSITORY / "scripts/ci-gate.toml")
        rules = locks.counted_map(settings, {})
        expected = {
            "native-android": "emulator-browser",
            "expo-device": "emulator-browser",
            "ts-browser": "emulator-browser",
            "keycloak-browser": "emulator-browser",
            "platform-e2e": "docker-heavy",
            "trace-suite-link": "docker-heavy",
            "trace-web": "docker-heavy",
            "trace-platform": "docker-heavy",
        }
        for step, resource in expected.items():
            with self.subTest(step=step):
                self.assertEqual(
                    [rule.name for rule in locks.counted_for({step}, rules)], [resource]
                )
        exclusive = locks.resource_map(settings)
        self.assertEqual(locks.resources_for({"platform-e2e", "ts-browser"}, exclusive), [])


if __name__ == "__main__":
    unittest.main()
