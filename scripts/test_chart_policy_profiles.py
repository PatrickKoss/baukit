"""The baukit-app render meets the KY-S and KY-R workload rules with every values profile."""

from __future__ import annotations

import unittest
from pathlib import Path

import yaml
from helm_render import helm_template
from process_runner import run_process

CHART = Path(__file__).resolve().parents[1] / "deploy/chart/baukit-app"
IMAGES = CHART / "tests/images-values.yaml"
PROFILES = {"default": IMAGES, **{path.stem: path for path in sorted(CHART.glob("ci/*.yaml"))}}
RELEASE = "profile-test"
WORKLOADS = {"Deployment", "StatefulSet", "Job"}
SERVING = {"Deployment", "StatefulSet"}
HOSTNAME = "kubernetes.io/hostname"
SINGLE_INSTANCE = "baukit.dev/single-instance"
MAX_REVISIONS = 5
PRIVILEGED_PORTS = 1024
FULL_PERCENT = 100
DRAIN_ENV_SUFFIX = "__SHUTDOWN__DRAIN_TIMEOUT"


def render(values: Path, *settings: str) -> list[dict]:
    command = ["helm", "template", RELEASE, str(CHART), "-f", str(values)]
    for setting in settings:
        command += ["--set", setting]
    result = helm_template(*command)
    if result.returncode != 0:
        raise AssertionError(result.stderr)
    return [doc for doc in yaml.safe_load_all(result.stdout) if doc]


def render_error(values: Path, *settings: str) -> str:
    command = ["helm", "template", RELEASE, str(CHART), "-f", str(values)]
    for setting in settings:
        command += ["--set", setting]
    result = run_process(command, capture_output=True, text=True, check=False)
    if result.returncode == 0:
        raise AssertionError(f"render with {settings} passed")
    return result.stderr


def name(doc: dict) -> str:
    return f"{doc['kind']}/{doc['metadata']['name']}"


def pod_spec(doc: dict) -> dict:
    return doc["spec"]["template"]["spec"]


def security_problems(container: dict) -> list[str]:
    problems = []
    own = container.get("securityContext") or {}
    if own.get("readOnlyRootFilesystem") is not True:
        problems.append("readOnlyRootFilesystem")
    if own.get("allowPrivilegeEscalation") is not False:
        problems.append("allowPrivilegeEscalation")
    if own.get("runAsNonRoot") is not True:
        problems.append("container runAsNonRoot")
    if (own.get("seccompProfile") or {}).get("type") != "RuntimeDefault":
        problems.append("container seccompProfile")
    if (own.get("capabilities") or {}).get("drop") != ["ALL"]:
        problems.append("capabilities.drop")
    for port in container.get("ports") or []:
        if port["containerPort"] < PRIVILEGED_PORTS:
            problems.append(f"containerPort {port['containerPort']}")
    return problems


def resource_problems(container: dict) -> list[str]:
    problems = []
    resources = container.get("resources") or {}
    requests, limits = resources.get("requests") or {}, resources.get("limits") or {}
    if "cpu" in limits:
        problems.append("cpu limit")
    if "memory" not in requests or str(requests["memory"]) != str(limits.get("memory")):
        problems.append("memory limit != request")
    if "ephemeral-storage" not in requests or "ephemeral-storage" not in limits:
        problems.append("ephemeral-storage")
    return problems


def probe_problems(container: dict) -> list[str]:
    problems = []
    if "livenessProbe" in container:
        if "startupProbe" not in container:
            problems.append("startupProbe")
        if container["livenessProbe"] == container.get("readinessProbe"):
            problems.append("liveness == readiness")
    return problems


def pod_problems(doc: dict) -> list[str]:
    spec = pod_spec(doc)
    pod = spec.get("securityContext") or {}
    problems = []
    if pod.get("runAsNonRoot") is not True:
        problems.append("pod runAsNonRoot")
    if (pod.get("seccompProfile") or {}).get("type") != "RuntimeDefault":
        problems.append("pod seccompProfile")
    for volume in spec.get("volumes") or []:
        if "emptyDir" in volume and not (volume["emptyDir"] or {}).get("sizeLimit"):
            problems.append(f"emptyDir {volume['name']} sizeLimit")
    for container in [*spec.get("initContainers", []), *spec["containers"]]:
        if any(
            "secretKeyRef" in (entry.get("valueFrom") or {}) for entry in container.get("env") or []
        ):
            problems.append(f"{container['name']}: secretKeyRef in env")
        if any("secretRef" in entry for entry in container.get("envFrom") or []):
            problems.append(f"{container['name']}: secretRef in envFrom")
        problems += [
            f"{container['name']}: {p}"
            for p in (
                security_problems(container)
                + resource_problems(container)
                + probe_problems(container)
            )
        ]
    return problems


def selected(selector: dict, labels: dict) -> bool:
    return all(labels.get(key) == value for key, value in selector.items())


def replicated(doc: dict, hpas: list[dict]) -> bool:
    targeting = [
        hpa
        for hpa in hpas
        if hpa["spec"]["scaleTargetRef"]["kind"] == doc["kind"]
        and hpa["spec"]["scaleTargetRef"]["name"] == doc["metadata"]["name"]
    ]
    if any(hpa["spec"]["maxReplicas"] > 1 for hpa in targeting):
        return True
    return doc["spec"].get("replicas", 1) > 1


def pod_count(doc: dict, hpas: list[dict]) -> int:
    for hpa in hpas:
        if hpa["spec"]["scaleTargetRef"]["name"] == doc["metadata"]["name"]:
            return hpa["spec"].get("minReplicas", 1)
    return doc["spec"].get("replicas", 1)


def budget_problems(budget: dict, pods: int) -> list[str]:
    spec = budget["spec"]
    problems = []
    if spec.get("unhealthyPodEvictionPolicy") != "AlwaysAllow":
        problems.append("unhealthyPodEvictionPolicy")
    if "minAvailable" in spec:
        value = str(spec["minAvailable"])
        too_high = int(value[:-1]) >= FULL_PERCENT if value.endswith("%") else int(value) >= pods
        if too_high:
            problems.append("minAvailable blocks drains")
    if "maxUnavailable" in spec and int(str(spec["maxUnavailable"]).rstrip("%")) <= 0:
        problems.append("maxUnavailable blocks drains")
    return problems


def availability_problems(doc: dict, docs: list[dict]) -> list[str]:
    hpas = [d for d in docs if d["kind"] == "HorizontalPodAutoscaler"]
    labels = doc["spec"]["template"]["metadata"]["labels"]
    budgets = [
        d
        for d in docs
        if d["kind"] == "PodDisruptionBudget"
        and selected(d["spec"]["selector"]["matchLabels"], labels)
    ]
    spread = [
        c
        for c in pod_spec(doc).get("topologySpreadConstraints") or []
        if c["topologyKey"] == HOSTNAME
    ]
    targeted = any(hpa["spec"]["scaleTargetRef"]["name"] == doc["metadata"]["name"] for hpa in hpas)
    if targeted and "replicas" in doc["spec"]:
        return ["replicas set under an HPA"]
    if not replicated(doc, hpas):
        return ["single replica with a PDB"] * bool(budgets) + [
            "single replica with a spread"
        ] * bool(spread)
    problems = [] if budgets else ["no PDB"]
    for budget in budgets:
        problems += budget_problems(budget, pod_count(doc, hpas))
    if not spread:
        problems.append("no hostname spread")
    return problems


def single_instance_problems(doc: dict) -> list[str]:
    problems = []
    if doc["spec"].get("strategy") != {"type": "Recreate"}:
        problems.append("single instance without Recreate")
    if doc["spec"].get("replicas", 1) > 1:
        problems.append("single instance with replicas")
    return problems


def rollout_problems(doc: dict, docs: list[dict]) -> list[str]:
    problems = []
    if doc["spec"].get("revisionHistoryLimit", 10) > MAX_REVISIONS:
        problems.append("revisionHistoryLimit")
    if not selected(
        doc["spec"]["selector"]["matchLabels"], doc["spec"]["template"]["metadata"]["labels"]
    ):
        problems.append("selector does not match the template")
    if doc["kind"] == "Deployment":
        strategy = doc["spec"].get("strategy") or {}
        annotations = doc["metadata"].get("annotations") or {}
        if annotations.get(SINGLE_INSTANCE) == "true":
            return problems + single_instance_problems(doc)
        if strategy.get("type") != "RollingUpdate":
            problems.append("strategy is not RollingUpdate")
        unavailable = str((strategy.get("rollingUpdate") or {}).get("maxUnavailable", "25%"))
        pods = pod_count(doc, [d for d in docs if d["kind"] == "HorizontalPodAutoscaler"])
        if unavailable == "100%" or (not unavailable.endswith("%") and int(unavailable) >= pods):
            problems.append("maxUnavailable takes every pod down")
    return problems


def shutdown_problems(doc: dict, services: list[dict]) -> list[str]:
    spec = pod_spec(doc)
    labels = doc["spec"]["template"]["metadata"]["labels"]
    grace = spec.get("terminationGracePeriodSeconds", 30)
    problems = []
    behind_service = any(selected(s["spec"].get("selector") or {}, labels) for s in services)
    for container in spec["containers"]:
        sleep = (
            ((container.get("lifecycle") or {}).get("preStop") or {})
            .get("sleep", {})
            .get("seconds", 0)
        )
        if behind_service and not sleep:
            problems.append(f"{container['name']}: no preStop sleep behind a Service")
        drains = [
            int(entry["value"])
            for entry in container.get("env") or []
            if entry["name"].endswith(DRAIN_ENV_SUFFIX)
        ]
        for drain in drains:
            if grace <= drain + sleep:
                problems.append(
                    f"{container['name']}: grace {grace} <= drain {drain} + sleep {sleep}"
                )
        if sleep >= grace:
            problems.append(f"{container['name']}: sleep {sleep} >= grace {grace}")
    return problems


def job_problems(doc: dict) -> list[str]:
    spec = doc["spec"]
    return [key for key in ("ttlSecondsAfterFinished", "backoffLimit") if key not in spec]


def problems_in(docs: list[dict]) -> dict[str, list[str]]:
    services = [d for d in docs if d["kind"] == "Service"]
    found = {}
    for doc in docs:
        if doc["kind"] not in WORKLOADS:
            continue
        problems = pod_problems(doc)
        if doc["kind"] in SERVING:
            problems += availability_problems(doc, docs)
            problems += rollout_problems(doc, docs)
            problems += shutdown_problems(doc, services)
        else:
            problems += job_problems(doc)
        if problems:
            found[name(doc)] = problems
    return found


class ProfilesTest(unittest.TestCase):
    def test_the_expected_profiles_exist(self) -> None:
        self.assertLessEqual({"replicas-1", "replicas-3", "hpa", "all-options"}, set(PROFILES))

    def test_every_profile_meets_the_workload_rules(self) -> None:
        for profile, values in PROFILES.items():
            with self.subTest(profile=profile):
                self.assertEqual(problems_in(render(values)), {})

    def test_secret_env_is_reported_with_env_delivery(self) -> None:
        found = problems_in(render(PROFILES["all-options"], "config.secretDelivery=env"))
        self.assertIn(f"Deployment/{RELEASE}-baukit-app-api", found)
        for workload, problems in found.items():
            with self.subTest(workload=workload):
                self.assertTrue(all("in env" in problem for problem in problems))

    def test_one_replica_renders_no_budget_and_no_spread(self) -> None:
        docs = render(PROFILES["replicas-1"])
        self.assertFalse([d for d in docs if d["kind"] == "PodDisruptionBudget"])
        for doc in docs:
            if doc["kind"] in SERVING:
                with self.subTest(workload=name(doc)):
                    self.assertNotIn("topologySpreadConstraints", pod_spec(doc))

    def test_three_replicas_render_a_budget_and_a_spread_each(self) -> None:
        docs = render(PROFILES["replicas-3"])
        serving = [d for d in docs if d["kind"] in SERVING]
        self.assertEqual(len(serving), 4)
        budgets = [d for d in docs if d["kind"] == "PodDisruptionBudget"]
        self.assertEqual(len(budgets), 4)
        for doc in serving:
            with self.subTest(workload=name(doc)):
                [constraint] = pod_spec(doc)["topologySpreadConstraints"]
                self.assertEqual(constraint["topologyKey"], HOSTNAME)
                self.assertEqual(constraint["whenUnsatisfiable"], "ScheduleAnyway")

    def test_a_single_instance_worker_is_declared_and_recreated(self) -> None:
        declared = {
            name(d): d["spec"]["strategy"]
            for d in render(PROFILES["single-instance"])
            if SINGLE_INSTANCE in (d["metadata"].get("annotations") or {})
        }
        self.assertEqual(
            declared, {f"Deployment/{RELEASE}-baukit-app-worker": {"type": "Recreate"}}
        )

    def test_a_single_instance_worker_rejects_a_second_replica(self) -> None:
        error = render_error(PROFILES["single-instance"], "worker.replicas=2")
        self.assertIn("worker.singleInstance allows at most one replica", error)
        render(PROFILES["single-instance"], "worker.replicas=0")

    def test_hpa_leaves_replicas_unset(self) -> None:
        docs = render(PROFILES["hpa"])
        api = next(d for d in docs if d["kind"] == "Deployment")
        self.assertNotIn("replicas", api["spec"])
        self.assertIn("topologySpreadConstraints", pod_spec(api))

    def test_multi_node_overlays_can_require_the_spread(self) -> None:
        docs = render(PROFILES["all-options"])
        serving = [d for d in docs if d["kind"] in SERVING]
        single = [name(d) for d in serving if d["spec"].get("replicas") == 1]
        self.assertEqual(single, ["Deployment/profile-test-baukit-app-loadtester"])
        for doc in serving:
            if name(doc) not in single:
                with self.subTest(workload=name(doc)):
                    [constraint] = pod_spec(doc)["topologySpreadConstraints"]
                    self.assertEqual(constraint["whenUnsatisfiable"], "DoNotSchedule")

    def test_every_pod_gets_the_allowed_priority_class(self) -> None:
        for profile in ("default", "all-options"):
            for doc in render(PROFILES[profile]):
                if doc["kind"] in WORKLOADS:
                    with self.subTest(profile=profile, workload=name(doc)):
                        self.assertEqual(pod_spec(doc)["priorityClassName"], "tenant-standard")


class CheckerBitesTest(unittest.TestCase):
    """Each rule in the checker flags the property it guards."""

    def mutated(self, profile: str, mutate) -> dict[str, list[str]]:
        docs = render(PROFILES[profile])
        mutate(docs)
        return problems_in(docs)

    @staticmethod
    def first(docs: list[dict], kind: str = "Deployment") -> dict:
        return next(d for d in docs if d["kind"] == kind)

    def assert_flags(self, profile: str, mutate, problem: str) -> None:
        found = self.mutated(profile, mutate)
        self.assertTrue(any(problem in p for ps in found.values() for p in ps), found)

    def test_flags_each_broken_property(self) -> None:
        def container(docs: list[dict]) -> dict:
            return pod_spec(self.first(docs))["containers"][0]

        cases = {
            "readOnlyRootFilesystem": lambda d: container(d)["securityContext"].pop(
                "readOnlyRootFilesystem"
            ),
            "container seccompProfile": lambda d: container(d)["securityContext"].pop(
                "seccompProfile"
            ),
            "containerPort 80": lambda d: container(d)["ports"][0].update(containerPort=80),
            "cpu limit": lambda d: container(d)["resources"]["limits"].update(cpu="1"),
            "memory limit != request": lambda d: container(d)["resources"]["limits"].update(
                memory="1Gi"
            ),
            "ephemeral-storage": lambda d: container(d)["resources"]["limits"].pop(
                "ephemeral-storage"
            ),
            "startupProbe": lambda d: container(d).pop("startupProbe"),
            "liveness == readiness": lambda d: container(d).update(
                readinessProbe=container(d)["livenessProbe"]
            ),
            "sizeLimit": lambda d: pod_spec(self.first(d))["volumes"][0]["emptyDir"].pop(
                "sizeLimit"
            ),
            "no preStop sleep": lambda d: container(d).pop("lifecycle"),
            "revisionHistoryLimit": lambda d: self.first(d)["spec"].update(revisionHistoryLimit=10),
            "takes every pod down": lambda d: self.first(d)["spec"]["strategy"][
                "rollingUpdate"
            ].update(maxUnavailable="100%"),
            "secretKeyRef": lambda d: container(d)["env"].append(
                {"name": "X", "valueFrom": {"secretKeyRef": {"name": "s", "key": "k"}}}
            ),
            "secretRef in envFrom": lambda d: container(d).update(
                envFrom=[{"secretRef": {"name": "s"}}]
            ),
        }
        for problem, mutate in cases.items():
            with self.subTest(problem=problem):
                self.assert_flags("replicas-3", mutate, problem)

    def test_flags_a_replicated_workload_without_budget_or_spread(self) -> None:
        self.assert_flags(
            "replicas-3",
            lambda d: d.remove(self.first(d, "PodDisruptionBudget")),
            "no PDB",
        )
        self.assert_flags(
            "replicas-3",
            lambda d: pod_spec(self.first(d)).pop("topologySpreadConstraints"),
            "no hostname spread",
        )
        self.assert_flags(
            "replicas-3",
            lambda d: self.first(d, "PodDisruptionBudget")["spec"].pop(
                "unhealthyPodEvictionPolicy"
            ),
            "unhealthyPodEvictionPolicy",
        )

    def test_flags_replicas_under_an_hpa(self) -> None:
        self.assert_flags(
            "hpa", lambda d: self.first(d)["spec"].update(replicas=2), "replicas set under an HPA"
        )

    def test_flags_jobs_without_limits(self) -> None:
        self.assert_flags(
            "default",
            lambda d: self.first(d, "Job")["spec"].pop("ttlSecondsAfterFinished"),
            "ttlSecondsAfterFinished",
        )
        self.assert_flags(
            "default", lambda d: self.first(d, "Job")["spec"].pop("backoffLimit"), "backoffLimit"
        )


class ChartRefusesTest(unittest.TestCase):
    """Values that would break a rule fail the render or the schema."""

    def test_refused_values(self) -> None:
        cases = {
            ("api.resources.limits.cpu=1",): "/api/resources/limits': 'not' failed",
            ("api.resources.limits.memory=1Gi",): "api.resources.limits.memory must equal",
            ("api.resources.limits.ephemeral-storage=null",): "ephemeral-storage",
            ("api.ports.http=80",): "/api/ports/http",
            (
                "web.enabled=true",
                "web.runtime.API_URL=https://api.example.com",
                "web.port=443",
            ): "/web/port",
            ("revisionHistoryLimit=6",): "/revisionHistoryLimit",
            ("api.strategy.maxUnavailable=100%",): "would take every pod down",
            ("api.strategy.maxUnavailable=1",): "would take every pod down",
            ("priorityClassName=system-cluster-critical",): "not in allowedPriorityClasses",
            (
                "redis.enabled=true",
                "redis.preStopSleepSeconds=30",
            ): "redis.preStopSleepSeconds (30) must be lower",
        }
        for settings, message in cases.items():
            with self.subTest(settings=settings):
                self.assertIn(message, render_error(IMAGES, *settings))

    def test_a_listed_priority_class_renders(self) -> None:
        docs = render(IMAGES, "priorityClassName=tenant-low", "allowedPriorityClasses={tenant-low}")
        self.assertEqual(
            pod_spec(next(d for d in docs if d["kind"] == "Deployment"))["priorityClassName"],
            "tenant-low",
        )

    def test_a_process_scaled_to_zero_accepts_any_max_unavailable(self) -> None:
        for unavailable in ("0", "1", "100%"):
            with self.subTest(unavailable=unavailable):
                docs = render(
                    IMAGES, "api.replicas=0", f"api.strategy.maxUnavailable={unavailable}"
                )
                deployment = next(d for d in docs if d["kind"] == "Deployment")
                self.assertEqual(deployment["spec"]["replicas"], 0)


if __name__ == "__main__":
    unittest.main()
