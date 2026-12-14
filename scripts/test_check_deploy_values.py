from __future__ import annotations

import contextlib
import importlib.util
import io
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

CHECK_PATH = Path(__file__).resolve().parent / "check-deploy-values.py"
SPEC = importlib.util.spec_from_file_location("check_deploy_values", CHECK_PATH)
assert SPEC is not None and SPEC.loader is not None
check = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = check
SPEC.loader.exec_module(check)

CHART = Path(__file__).resolve().parents[1] / "deploy/chart/baukit-app"
KUSTOMIZATION = "apiVersion: kustomize.config.k8s.io/v1beta1\nkind: Kustomization\n"

BASE_RELEASE = """\
apiVersion: helm.toolkit.fluxcd.io/v2
kind: HelmRelease
metadata:
  name: demo
spec:
  releaseName: demo
  chart:
    spec:
      chart: ./deploy/chart/baukit-app
  values:
    product: demo
    api:
      image: {repository: registry.example/demo-api}
    worker:
      enabled: true
      image: {repository: registry.example/demo-worker}
    migration:
      image: {repository: registry.example/demo-migrate}
"""

ENVIRONMENT = """\
apiVersion: helm.toolkit.fluxcd.io/v2
kind: HelmRelease
metadata:
  name: demo
spec:
  values:
    deploymentEnvironment: testing
    backing:
      redis:
        mode: dedicated
    api:
      image: {tag: 1.0.0}
    worker:
      image: {tag: 1.0.0}
    migration:
      image: {tag: 1.0.0}
"""

REDIS_SHARED_COMPONENT = """\
apiVersion: kustomize.config.k8s.io/v1alpha1
kind: Component
resources:
  - redis-secret.yaml
patches:
  - patch: |-
      apiVersion: helm.toolkit.fluxcd.io/v2
      kind: HelmRelease
      metadata:
        name: demo
      spec:
        values:
          backing:
            redis:
              mode: shared
  - target:
      group: helm.toolkit.fluxcd.io
      kind: HelmRelease
      name: demo
    patch: |-
      - op: add
        path: /spec/values/config/existingSecretRefs/-
        value:
          name: demo-redis
"""

REDIS_SECRET = """\
apiVersion: v1
kind: Secret
metadata:
  name: demo-redis
stringData:
  DEMO__RATE_LIMIT__REDIS_URL: redis+sentinel://demo:secret@redis-sentinel:26379/mymaster
"""

SHARED_REDIS_ENVIRONMENT = ENVIRONMENT.replace(
    "    backing:\n      redis:\n        mode: dedicated\n", ""
)


def write(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(textwrap.dedent(text))


def product(root: Path, environment: str = ENVIRONMENT) -> Path:
    gitops = root / "deploy/gitops"
    write(gitops / "base/helmrelease.yaml", BASE_RELEASE)
    write(gitops / "base/kustomization.yaml", f"{KUSTOMIZATION}resources:\n  - helmrelease.yaml\n")
    write(gitops / "testing/environment.yaml", environment)
    write(
        gitops / "testing/kustomization.yaml",
        f"{KUSTOMIZATION}namespace: demo-testing\n"
        "resources:\n  - ../base\npatches:\n  - path: environment.yaml\n",
    )
    write(
        gitops / "shared/kustomization.yaml",
        "apiVersion: kustomize.config.k8s.io/v1alpha1\nkind: Component\n",
    )
    return root


def shared_redis_product(root: Path, environment: str) -> Path:
    product(root, environment)
    gitops = root / "deploy/gitops"
    base = gitops / "base/helmrelease.yaml"
    base.write_text(
        base.read_text() + "    config:\n      existingSecretRefs:\n        - name: demo-app\n"
    )
    write(gitops / "backing/redis-shared/kustomization.yaml", REDIS_SHARED_COMPONENT)
    write(gitops / "backing/redis-shared/redis-secret.yaml", REDIS_SECRET)
    kustomization = gitops / "testing/kustomization.yaml"
    kustomization.write_text(
        kustomization.read_text() + "components:\n  - ../backing/redis-shared\n"
    )
    return root


def use_chart_ref(root: Path, url: str = "oci://registry.example/charts/baukit-app") -> Path:
    base = root / "deploy/gitops/base"
    release = base / "helmrelease.yaml"
    release.write_text(
        release.read_text().replace(
            "  chart:\n    spec:\n      chart: ./deploy/chart/baukit-app\n",
            "  chartRef: {kind: OCIRepository, name: source}\n",
        )
    )
    write(
        base / "source.yaml",
        "apiVersion: source.toolkit.fluxcd.io/v1\nkind: OCIRepository\n"
        f"metadata: {{name: source}}\nspec: {{url: '{url}', ref: {{tag: 1.0.0}}}}\n",
    )
    kustomization = base / "kustomization.yaml"
    kustomization.write_text(kustomization.read_text() + "  - source.yaml\n")
    return root


def run_main(root: Path, *flags: str) -> tuple[int, str]:
    stderr = io.StringIO()
    with contextlib.redirect_stderr(stderr), contextlib.redirect_stdout(io.StringIO()):
        status = check.main(["check-deploy-values.py", *flags, str(root), str(CHART)])
    return status, stderr.getvalue()


class DeployValuesTest(unittest.TestCase):
    def test_overlays_skip_base_and_components(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = product(Path(directory))
            self.assertEqual(check.overlays(root), [root / "deploy/gitops/testing"])

    def test_clean_overlay_passes(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            self.assertEqual(run_main(product(Path(directory))), (0, ""))

    def test_worker_env_that_repeats_a_chart_variable_fails(self) -> None:
        worker = "    worker:\n      image: {tag: 1.0.0}\n"
        environment = ENVIRONMENT.replace(
            worker,
            worker
            + "      redis: {enabled: true}\n"
            + "      env:\n        - {name: DEMO__RATE_LIMIT__REDIS_URL, value: redis://demo-redis:6379}\n",
        )
        with tempfile.TemporaryDirectory() as directory:
            status, stderr = run_main(product(Path(directory), environment))
        self.assertEqual(status, 1)
        self.assertIn(
            "deploy/gitops/testing: HelmRelease demo: Deployment demo-baukit-app-worker", stderr
        )
        self.assertIn("sets DEMO__RATE_LIMIT__REDIS_URL 2 times", stderr)

    def test_shared_redis_with_the_component_secret_ref_passes(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = shared_redis_product(Path(directory), SHARED_REDIS_ENVIRONMENT)
            self.assertEqual(run_main(root), (0, ""))

    def test_overlay_that_replaces_the_secret_refs_drops_shared_redis_and_fails(self) -> None:
        environment = SHARED_REDIS_ENVIRONMENT + (
            "    config:\n      existingSecretRefs:\n        - name: demo-app\n"
            "        - name: demo-testing-extra\n"
        )
        with tempfile.TemporaryDirectory() as directory:
            status, stderr = run_main(shared_redis_product(Path(directory), environment))
        self.assertEqual(status, 1)
        self.assertIn(
            "deploy/gitops/testing: HelmRelease demo: backing.redis.mode is shared", stderr
        )
        self.assertIn("['demo-app', 'demo-testing-extra']", stderr)

    def test_shared_redis_url_may_come_from_a_secret_of_the_api_alone(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = shared_redis_product(Path(directory), SHARED_REDIS_ENVIRONMENT)
            write(
                root / "deploy/gitops/backing/redis-shared/kustomization.yaml",
                REDIS_SHARED_COMPONENT.replace(
                    "path: /spec/values/config/existingSecretRefs/-\n"
                    "        value:\n          name",
                    "path: /spec/values/api\n        value:\n"
                    "          existingSecretRefs:\n            - name",
                ),
            )
            self.assertEqual(run_main(root), (0, ""))

    def test_shared_redis_url_may_come_from_a_mapped_key(self) -> None:
        for key, status in (("url", 0), ("other", 1)):
            with self.subTest(key=key), tempfile.TemporaryDirectory() as directory:
                root = shared_redis_product(Path(directory), SHARED_REDIS_ENVIRONMENT)
                component = root / "deploy/gitops/backing/redis-shared"
                write(
                    component / "redis-secret.yaml",
                    REDIS_SECRET.replace("DEMO__RATE_LIMIT__REDIS_URL", "url"),
                )
                write(
                    component / "kustomization.yaml",
                    REDIS_SHARED_COMPONENT
                    + "          items:\n"
                    + f"            - {{key: {key}, path: DEMO__RATE_LIMIT__REDIS_URL}}\n",
                )
                self.assertEqual(run_main(root)[0], status)

    def test_values_the_chart_schema_rejects_fail(self) -> None:
        environment = ENVIRONMENT + "      unknownKey: true\n"
        with tempfile.TemporaryDirectory() as directory:
            status, stderr = run_main(product(Path(directory), environment))
        self.assertEqual(status, 1)
        self.assertIn("deploy/gitops/testing: helm lint failed", stderr)

    def test_missing_overlays_fail(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            status, stderr = run_main(Path(directory))
        self.assertEqual(status, 1)
        self.assertIn("deploy/gitops has no overlay", stderr)

    def test_external_release_allows_missing_and_plain_overlays(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.assertEqual(run_main(root, "--external-release"), (0, ""))
            overlay = root / "deploy/gitops/lab"
            write(overlay / "kustomization.yaml", f"{KUSTOMIZATION}resources:\n  - config.yaml\n")
            write(
                overlay / "config.yaml",
                "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: demo\n",
            )
            self.assertEqual(run_main(root, "--external-release"), (0, ""))
            status, stderr = run_main(root)
        self.assertEqual(status, 1)
        self.assertIn("deploy/gitops/lab: renders no HelmRelease", stderr)

    def test_external_release_still_checks_the_chart_values(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = product(Path(directory), ENVIRONMENT + "      unknownKey: true\n")
            status, stderr = run_main(root, "--external-release")
        self.assertEqual(status, 1)
        self.assertIn("deploy/gitops/testing: helm lint failed", stderr)

    def test_a_release_with_a_chart_ref_is_rendered(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = use_chart_ref(product(Path(directory)))
            self.assertEqual(run_main(root, "--external-release"), (0, ""))
            environment = root / "deploy/gitops/testing/environment.yaml"
            environment.write_text(ENVIRONMENT + "      unknownKey: true\n")
            status, stderr = run_main(root, "--external-release")
        self.assertEqual(status, 1)
        self.assertIn("deploy/gitops/testing: helm lint failed", stderr)

    def test_a_release_of_another_chart_fails_also_with_an_external_release(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = use_chart_ref(product(Path(directory)), "oci://registry.example/umbrella")
            status, stderr = run_main(root, "--external-release")
        self.assertEqual(status, 1)
        self.assertIn("HelmRelease demo installs oci://registry.example/umbrella", stderr)

    def test_a_patch_whose_target_matches_no_resource_fails(self) -> None:
        patches = (
            "  - target: {kind: HelmRelease, name: demo}\n"
            '    patch: \'[{"op": "add", "path": "/spec/interval", "value": "5m"}]\'\n'
            "  - target: {kind: HTTPRoute, name: demo}\n"
            '    patch: \'[{"op": "add", "path": "/spec/timeout", "value": "5m"}]\'\n'
        )
        for place in ("testing", "shared"):
            with self.subTest(place=place), tempfile.TemporaryDirectory() as directory:
                root = product(Path(directory))
                overlay = root / "deploy/gitops/testing/kustomization.yaml"
                file = root / f"deploy/gitops/{place}/kustomization.yaml"
                if place == "shared":
                    overlay.write_text(overlay.read_text() + "components: [../shared]\n")
                    file.write_text(file.read_text() + "patches:\n")
                file.write_text(file.read_text() + patches)
                before = file.read_text()
                status, stderr = run_main(root)
                self.assertEqual(file.read_text(), before)
                self.assertEqual(status, 1)
                self.assertEqual(stderr.count("deploy values:"), 1)
                self.assertIn(
                    f"a patch in deploy/gitops/{place}/kustomization.yaml matches no resource "
                    "(kind HTTPRoute, name demo)",
                    stderr,
                )

    def test_duplicate_env_checks_init_containers_and_jobs(self) -> None:
        job = {
            "kind": "Job",
            "metadata": {"name": "migrate"},
            "spec": {
                "template": {
                    "spec": {
                        "initContainers": [{"name": "wait", "env": [{"name": "A"}, {"name": "A"}]}],
                        "containers": [{"name": "migrate", "env": [{"name": "A"}]}],
                    }
                }
            },
        }
        service = {"kind": "Service", "metadata": {"name": "api"}, "spec": {}}
        self.assertEqual(
            check.duplicate_env([job, service]),
            [
                "Job migrate container wait sets A 2 times; "
                "server-side apply rejects duplicate env entries"
            ],
        )


if __name__ == "__main__":
    unittest.main()
