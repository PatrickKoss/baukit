from __future__ import annotations

import subprocess
import unittest
from pathlib import Path

from process_runner import run_process

CHART = Path(__file__).resolve().parents[1] / "deploy/chart/baukit-app"
IMAGES = CHART / "tests/images-values.yaml"
RELEASE = "pdb-test"


class PodDisruptionBudgetChartTest(unittest.TestCase):
    def render(self, *settings: str) -> subprocess.CompletedProcess:
        command = ["helm", "template", RELEASE, str(CHART), "-f", str(IMAGES)]
        for setting in settings:
            command.extend(["--set", setting])
        return run_process(command, capture_output=True, text=True, check=False)

    def budgets(self, *settings: str) -> dict[str, str]:
        result = self.render(*settings)
        self.assertEqual(result.returncode, 0, result.stderr)
        docs = [doc for doc in result.stdout.split("---") if "kind: PodDisruptionBudget" in doc]
        return {self.name_of(doc): doc for doc in docs}

    @staticmethod
    def name_of(doc: str) -> str:
        for line in doc.splitlines():
            if line.startswith("  name: "):
                return line.removeprefix("  name: ").strip()
        raise AssertionError(f"budget without a name:\n{doc}")

    def test_single_replicas_get_no_budget(self) -> None:
        self.assertEqual(self.budgets("worker.enabled=true"), {})

    def test_scaled_processes_get_max_unavailable_one_by_default(self) -> None:
        budgets = self.budgets("worker.enabled=true", "api.replicas=2", "worker.replicas=3")
        self.assertEqual(
            sorted(budgets), [f"{RELEASE}-baukit-app-api", f"{RELEASE}-baukit-app-worker"]
        )
        for budget in budgets.values():
            self.assertIn("  maxUnavailable: 1\n", budget)
            self.assertNotIn("minAvailable", budget)

    def test_autoscaling_turns_on_the_api_budget(self) -> None:
        budgets = self.budgets("autoscaling.enabled=true")
        self.assertEqual(list(budgets), [f"{RELEASE}-baukit-app-api"])

    def test_a_replicated_budget_cannot_be_switched_off(self) -> None:
        result = self.render("api.replicas=3", "api.podDisruptionBudget.enabled=false")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("additional properties 'enabled'", result.stderr)

    def test_budgets_evict_unhealthy_pods(self) -> None:
        budgets = self.budgets("worker.enabled=true", "api.replicas=3", "worker.replicas=3")
        self.assertEqual(len(budgets), 2)
        for budget in budgets.values():
            self.assertIn("  unhealthyPodEvictionPolicy: AlwaysAllow\n", budget)

    def test_an_hpa_from_one_replica_still_gets_a_budget(self) -> None:
        budgets = self.budgets("autoscaling.enabled=true", "autoscaling.minReplicas=1")
        self.assertEqual(list(budgets), [f"{RELEASE}-baukit-app-api"])

    def test_an_hpa_capped_at_one_replica_gets_none(self) -> None:
        budgets = self.budgets(
            "autoscaling.enabled=true", "autoscaling.minReplicas=1", "autoscaling.maxReplicas=1"
        )
        self.assertEqual(budgets, {})

    def test_sentinel_redis_gets_a_budget(self) -> None:
        self.assertEqual(self.budgets("redis.enabled=true"), {})
        budgets = self.budgets("redis.enabled=true", "redis.replicas=3")
        self.assertEqual(list(budgets), [f"{RELEASE}-baukit-app-redis"])
        self.assertIn("  maxUnavailable: 1\n", next(iter(budgets.values())))

    def test_budgets_that_block_every_drain_fail(self) -> None:
        cases = {
            "api.podDisruptionBudget.minAvailable=3": "minAvailable (3) must stay below the 3 pods",
            "api.podDisruptionBudget.minAvailable=100%": "minAvailable (100%) must stay below",
            "api.podDisruptionBudget.maxUnavailable=0": "maxUnavailable (0) must be above zero",
            "api.podDisruptionBudget.maxUnavailable=0%": "maxUnavailable (0%) must be above zero",
        }
        for setting, message in cases.items():
            with self.subTest(setting=setting):
                result = self.render("api.replicas=3", setting)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(message, result.stderr)
        self.assertEqual(
            len(self.budgets("api.replicas=3", "api.podDisruptionBudget.minAvailable=2")), 1
        )

    def test_hpa_budget_is_checked_against_the_minimum(self) -> None:
        result = self.render(
            "autoscaling.enabled=true",
            "autoscaling.minReplicas=2",
            "api.podDisruptionBudget.minAvailable=2",
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("must stay below the 2 pods", result.stderr)

    def test_api_budget_selects_the_api_pods(self) -> None:
        budgets = self.budgets("api.replicas=2", "api.podDisruptionBudget.minAvailable=1")
        self.assertEqual(list(budgets), [f"{RELEASE}-baukit-app-api"])
        api = budgets[f"{RELEASE}-baukit-app-api"]
        self.assertIn("apiVersion: policy/v1", api)
        self.assertIn("  minAvailable: 1\n", api)
        self.assertNotIn("maxUnavailable", api)
        self.assertIn("baukit.dev/process: api", api)
        self.assertIn(f"app.kubernetes.io/instance: {RELEASE}", api)

    def test_worker_budget_selects_the_worker_pods(self) -> None:
        budgets = self.budgets(
            "worker.enabled=true",
            "worker.replicas=2",
            "worker.podDisruptionBudget.maxUnavailable=50%",
        )
        self.assertEqual(list(budgets), [f"{RELEASE}-baukit-app-worker"])
        worker = budgets[f"{RELEASE}-baukit-app-worker"]
        self.assertIn('  maxUnavailable: "50%"\n', worker)
        self.assertNotIn("minAvailable", worker)
        self.assertIn("baukit.dev/process: worker", worker)

    def test_selectors_match_the_deployment_selectors(self) -> None:
        result = self.render(
            "worker.enabled=true",
            "api.replicas=2",
            "worker.replicas=2",
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        docs = result.stdout.split("---")
        for process in ["api", "worker"]:
            with self.subTest(process=process):
                name = f"name: {RELEASE}-baukit-app-{process}\n"
                deployment = next(d for d in docs if "kind: Deployment" in d and name in d)
                budget = next(d for d in docs if "kind: PodDisruptionBudget" in d and name in d)
                # The budget leaves out baukit.dev/workload to cover the -primary pods.
                workload = f"baukit.dev/workload: {RELEASE}-baukit-app-{process}"
                self.assertIn(workload, self.match_labels(deployment))
                self.assertEqual(
                    self.match_labels(budget),
                    [label for label in self.match_labels(deployment) if label != workload],
                )

    @staticmethod
    def match_labels(doc: str) -> list[str]:
        lines = doc.splitlines()
        start = next(i for i, line in enumerate(lines) if line.strip() == "matchLabels:")
        indent = len(lines[start]) - len(lines[start].lstrip()) + 2
        labels = []
        for line in lines[start + 1 :]:
            if len(line) - len(line.lstrip()) != indent:
                break
            labels.append(line.strip())
        return labels

    def test_web_budget_selects_the_web_pods(self) -> None:
        web_settings = ["web.enabled=true", "web.contentSecurityPolicy=default-src 'self'"]
        self.assertEqual(self.budgets(*web_settings), {})
        result = self.render(*web_settings, "web.replicas=2")
        self.assertEqual(result.returncode, 0, result.stderr)
        docs = result.stdout.split("---")
        name = f"name: {RELEASE}-baukit-app-web\n"
        budget = next(d for d in docs if "kind: PodDisruptionBudget" in d and name in d)
        deployment = next(d for d in docs if "kind: Deployment" in d and name in d)
        self.assertIn("  maxUnavailable: 1\n", budget)
        self.assertEqual(self.match_labels(budget), self.match_labels(deployment))

    def test_web_budget_needs_the_web(self) -> None:
        self.assertEqual(self.budgets("web.replicas=2"), {})

    def test_worker_budget_needs_the_worker(self) -> None:
        self.assertEqual(self.budgets("worker.replicas=2"), {})

    def test_both_fields_fail(self) -> None:
        for process in ["api", "worker"]:
            with self.subTest(process=process):
                result = self.render(
                    "worker.enabled=true",
                    f"{process}.replicas=2",
                    f"{process}.podDisruptionBudget.minAvailable=1",
                    f"{process}.podDisruptionBudget.maxUnavailable=1",
                )
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(
                    f"{process}.podDisruptionBudget sets both minAvailable and maxUnavailable",
                    result.stderr,
                )

    def test_budget_renders_alongside_the_hpa(self) -> None:
        result = self.render("autoscaling.enabled=true", "api.podDisruptionBudget.minAvailable=1")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("kind: HorizontalPodAutoscaler", result.stdout)
        self.assertEqual(result.stdout.count("kind: PodDisruptionBudget"), 1)

    def test_readme_documents_the_values(self) -> None:
        readme = (CHART / "README.md").read_text()
        for process in ["api", "worker", "web"]:
            self.assertIn(f"`{process}.podDisruptionBudget.minAvailable`", readme)


if __name__ == "__main__":
    unittest.main()
