import os
import tempfile
import unittest
from pathlib import Path

import helm_yaml

RELEASE = Path(__file__).resolve().parent.parent / "observability-stack/kube-prometheus-stack.yaml"
TEST_CONFIG_MAP = "kube-prometheus-stack-grafana-test"
BATS_HEADER = '@test "Test Health" {'
FAKE_WGET = """\
#!/bin/sh
echo x >> "$STATE/calls"
if [ "$(wc -l < "$STATE/calls")" -le "$REFUSALS" ]; then
  echo "wget: can't connect to remote host: Connection refused" >&2
  exit 1
fi
echo "  HTTP/1.1 $STATUS Answer" >&2
"""


def health_script() -> str:
    (release,) = helm_yaml.parse_documents([RELEASE.read_text()])
    patches = release["spec"]["postRenderers"][0]["kustomize"]["patches"]
    patch = next(p["patch"] for p in patches if p["target"].get("name") == TEST_CONFIG_MAP)
    (config_map,) = helm_yaml.parse_documents([patch])
    return config_map["data"]["run.sh"]


class GrafanaHelmTest(unittest.TestCase):
    def run_test(self, refusals: int, status: int) -> tuple[int, int]:
        script = health_script()
        self.assertIn(BATS_HEADER, script)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for name, body in (("wget", FAKE_WGET), ("sleep", "#!/bin/sh\n")):
                (root / name).write_text(body)
                (root / name).chmod(0o755)
            result = helm_yaml.process_runner.run_process(
                ["bash", "-ec", script.replace(BATS_HEADER, "health() {") + "\nhealth"],
                env={
                    "PATH": f"{root}:{os.environ['PATH']}",
                    "STATE": directory,
                    "REFUSALS": str(refusals),
                    "STATUS": str(status),
                },
                capture_output=True,
                check=False,
            )
            calls = len((root / "calls").read_text().splitlines())
        return result.returncode, calls

    def test_a_refused_first_connection_is_retried(self):
        self.assertEqual(self.run_test(refusals=1, status=200), (0, 2))

    def test_an_unhealthy_grafana_fails(self):
        code, calls = self.run_test(refusals=0, status=503)
        self.assertNotEqual(code, 0)
        self.assertGreater(calls, 1)

    def test_flux_substitution_leaves_the_script_alone(self):
        self.assertNotIn("${", health_script())


if __name__ == "__main__":
    unittest.main()
