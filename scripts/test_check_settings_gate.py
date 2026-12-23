import re
import tempfile
import tomllib
import unittest
from pathlib import Path

from process_runner import run_process
from test_ci_gate import ROOT, listed_steps, load_gate

STEP = "baukit-check"
SETTINGS = "baukit-check.toml"
PRODUCT_GATE = ROOT / "templates/common/__strict__/scripts/quality-gate.sh"


def product_steps(gate):
    line = re.search(rf"^{STEP} .*$", PRODUCT_GATE.read_text(), re.MULTILINE)
    return gate.parse_steps(line.group(0) + "\n")


class CheckSettingsCacheTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.gate = load_gate()
        self.root = Path(directory.name) / "repository"
        self.cache_home = Path(directory.name) / "cache"
        self.root.mkdir()
        self.git("init", "-q")
        self.git("config", "user.email", "gate@example.invalid")
        self.git("config", "user.name", "gate")
        self.commit({SETTINGS: "[docs]\n", "src/lib.rs": ""})

    def git(self, *arguments):
        result = run_process(
            ["git", "-C", str(self.root), *arguments], capture_output=True, text=True, check=False
        )
        return result.stdout.strip() if result.returncode == 0 else None

    def commit(self, files):
        for name, text in files.items():
            path = self.root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)
        self.git("add", "-A")
        self.git("commit", "-qm", "change")

    def open_cache(self, steps, settings):
        specs = [self.gate.StepSpec(step.name, step.mode, step.tokens) for step in steps]
        request = self.gate.CacheRequest(
            [spec for spec in specs if spec.name == STEP],
            settings,
            self.gate.input_map(settings),
            self.gate.Machinery(self.root / "settings.toml", ()),
            {"XDG_CACHE_HOME": str(self.cache_home)},
            prober=lambda command: "0:1.0",
        )
        cache, line = self.gate.open_cache(request, self.git)
        self.assertIsNotNone(cache, line)
        return cache

    def assert_changed_settings_run_the_check_again(self, steps, settings):
        cache = self.open_cache(steps, settings)
        self.assertTrue(cache.store(STEP, 1, Path("check.log")))
        self.assertIsNotNone(self.open_cache(steps, settings).lookup(STEP))

        self.commit({SETTINGS: "[docs]\nmax-lines = 300\n"})
        self.assertIsNone(self.open_cache(steps, settings).lookup(STEP))

        quality = settings.get("quality", {})
        selection = self.gate.select(
            [SETTINGS],
            quality.get("affected", {}),
            self.gate.shared_paths(settings),
            self.gate.docs_only_paths(settings),
        )
        planned = {item.step.name for item in self.gate.plan(steps, selection)}
        self.assertIn(STEP, planned)

    def test_changed_check_settings_never_use_a_cached_pass(self):
        settings = tomllib.loads((ROOT / "scripts/ci-gate.toml").read_text())
        self.assert_changed_settings_run_the_check_again(listed_steps(), settings)

    def test_changed_check_settings_never_use_a_cached_pass_in_a_product(self):
        unrelated = {"quality": {"affected": {SETTINGS: []}}}
        self.assert_changed_settings_run_the_check_again(product_steps(self.gate), unrelated)


if __name__ == "__main__":
    unittest.main()
