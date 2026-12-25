import importlib.util
import ipaddress
import json
import os
import re
import shutil
import subprocess
import tempfile
import tomllib
import unittest
from pathlib import Path
from typing import NamedTuple

import yaml

FALCO_DIR = Path(__file__).resolve().parent
REPO_ROOT = FALCO_DIR.parents[2]
SCRIPT = FALCO_DIR / "validate-rules.sh"
PLATFORM_DIR = FALCO_DIR.parent
BAUKIT_RULES = FALCO_DIR / "rules/baukit.rules.yaml"
K8SAUDIT_RULES = FALCO_DIR / "k8saudit-rules/baukit.k8saudit.rules.yaml"
K8SAUDIT_RELEASE = FALCO_DIR / "k8saudit-helm-release.yaml"


def load_process_runner():
    spec = importlib.util.spec_from_file_location(
        "process_runner", REPO_ROOT / "scripts/process_runner.py"
    )
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


PROCESS_RUNNER = load_process_runner()

BROKEN_RULES = {
    "undefined macro": """
- rule: Broken baukit rule
  desc: Uses a macro nobody defined.
  condition: spawned_process and no_such_baukit_macro
  output: broken | process=%proc.name
  priority: WARNING
""",
    "misspelled output field": """
- rule: Broken baukit rule
  desc: Prints a field that does not exist.
  condition: spawned_process
  output: broken | pod=%k8s.pod.nmae
  priority: WARNING
""",
}


def validate(*rules_files: Path) -> subprocess.CompletedProcess[str]:
    return PROCESS_RUNNER.run_process(
        [str(SCRIPT), *map(str, rules_files)], capture_output=True, text=True
    )


REFUSING_REGISTRY_DOCKER = """#!/usr/bin/env bash
case "$*" in
"image inspect "*) exit 1 ;;
"pull "*)
  printf 'pull\\n' >>"$FAKE_DOCKER_DIR/pulls"
  (($(wc -l <"$FAKE_DOCKER_DIR/pulls") > 1)) || {
    echo "$PULL_FAILURE" >&2
    exit 1
  }
  ;;
*falcoctl@*)
  printf 'attempt\\n' >>"$FAKE_DOCKER_DIR/attempts"
  (($(wc -l <"$FAKE_DOCKER_DIR/attempts") > REFUSED_DOWNLOADS)) || {
    echo 'response status code 429: toomanyrequests' >&2
    exit 1
  }
  for argument in "$@"; do
    [[ $argument != *:/plugins ]] || touch "${argument%:/plugins}/libk8saudit.so"
  done
  ;;
*) echo 'rules: Ok' ;;
esac
"""


class PluginDownloadTest(unittest.TestCase):
    def validate_with_refusals(
        self, refused: int, pull_failure: str = "read: connection reset by peer"
    ) -> tuple[subprocess.CompletedProcess[str], int]:
        with tempfile.TemporaryDirectory() as directory:
            docker = Path(directory) / "docker"
            docker.write_text(REFUSING_REGISTRY_DOCKER, encoding="utf-8")
            docker.chmod(0o755)
            result = PROCESS_RUNNER.run_process(
                [str(SCRIPT), "--k8saudit", str(K8SAUDIT_RULES)],
                capture_output=True,
                text=True,
                env={
                    **os.environ,
                    "PATH": f"{directory}:{os.environ['PATH']}",
                    "XDG_CACHE_HOME": f"{directory}/cache",
                    "FAKE_DOCKER_DIR": directory,
                    "PULL_FAILURE": pull_failure,
                    "DOCKER_RETRY_DELAY_SECONDS": "0",
                    "REFUSED_DOWNLOADS": str(refused),
                    "BAUKIT_FALCO_PLUGIN_ATTEMPTS": "3",
                    "BAUKIT_FALCO_PLUGIN_BACKOFF_SECONDS": "0",
                },
            )
            attempts = Path(directory) / "attempts"
            if not attempts.exists():
                return result, 0
            return result, len(attempts.read_text(encoding="utf-8").splitlines())

    def test_a_missing_falco_image_ends_the_check(self) -> None:
        result, attempts = self.validate_with_refusals(0, "manifest unknown: manifest unknown")

        self.assertNotEqual(result.returncode, 0)
        self.assertEqual((attempts, "attempt 1 of" in result.stderr), (0, False), result.stderr)

    def test_a_refused_download_is_tried_again(self) -> None:
        result, attempts = self.validate_with_refusals(2)

        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(attempts, 3)

    def test_a_registry_that_keeps_refusing_fails_the_check(self) -> None:
        result, attempts = self.validate_with_refusals(99)

        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(attempts, 3)
        self.assertIn("plugin/k8saudit@sha256:", result.stderr)
        self.assertIn("in 3 attempts", result.stderr)


class ValidateRulesTest(unittest.TestCase):
    def test_shipped_rules_validate(self) -> None:
        result = validate()

        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("baukit.rules.yaml: Ok", result.stdout)
        self.assertIn("baukit.k8saudit.rules.yaml: Ok", result.stdout)

    def test_broken_rules_fail(self) -> None:
        for name, content in BROKEN_RULES.items():
            with self.subTest(name), tempfile.TemporaryDirectory() as directory:
                rules_file = Path(directory) / "broken.rules.yaml"
                rules_file.write_text(content, encoding="utf-8")

                result = validate(rules_file)

                self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_broken_k8saudit_rules_fail(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            rules_file = Path(directory) / "broken.rules.yaml"
            rules_file.write_text(
                "- rule: Broken audit rule\n  desc: Misspells a k8saudit field.\n"
                "  condition: ka.verbb=get\n  output: broken\n  priority: WARNING\n"
                "  source: k8s_audit\n",
                encoding="utf-8",
            )

            result = validate(Path("--k8saudit"), rules_file)

            self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_k8saudit_rules_need_the_plugin(self) -> None:
        result = validate(K8SAUDIT_RULES)

        self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)


RESTORE_TEST = "system:serviceaccount:postgres:postgres-restore-test"
CNPG_OPERATOR = "system:serviceaccount:cnpg-system:cloudnative-pg"


FLAGGER = "system:serviceaccount:flagger-system:flagger"


class SecretRequest(NamedTuple):
    user: str
    namespace: str
    verb: str
    name: str = "s"
    decision: str = "allow"


def secret_event(index: int, request: SecretRequest) -> str:
    event = json.loads(audit_event(index, request.user, request.namespace, "", request.verb))
    event["requestURI"] = f"/api/v1/namespaces/{request.namespace}/secrets/{request.name}"
    event["objectRef"] = {
        "resource": "secrets",
        "namespace": request.namespace,
        "name": request.name,
        "apiVersion": "v1",
    }
    event["responseStatus"]["code"] = 200
    event["annotations"]["authorization.k8s.io/decision"] = request.decision
    return json.dumps(event)


def audit_event(index: int, user: str, namespace: str, subresource: str, verb: str) -> str:
    timestamp = f"2026-11-16T21:00:{index:02d}Z"
    return json.dumps(
        {
            "kind": "Event",
            "apiVersion": "audit.k8s.io/v1",
            "level": "Metadata",
            "auditID": f"00000000-0000-0000-0000-{index:012d}",
            "stage": "ResponseComplete",
            "requestURI": f"/api/v1/namespaces/{namespace}/pods/p/{subresource}?command=true",
            "verb": verb,
            "user": {"username": user, "groups": ["system:authenticated"]},
            "sourceIPs": ["10.42.0.9"],
            "objectRef": {
                "resource": "pods",
                "namespace": namespace,
                "name": "p",
                "apiVersion": "v1",
                "subresource": subresource,
            },
            "responseStatus": {"metadata": {}, "code": 101},
            "requestReceivedTimestamp": timestamp,
            "stageTimestamp": timestamp,
            "annotations": {"authorization.k8s.io/decision": "allow"},
        }
    )


class K8sAuditReplayTest(unittest.TestCase):
    def test_only_operator_execs_into_postgres_are_expected(self) -> None:
        events = [
            (CNPG_OPERATOR, "postgres", "exec", "create"),
            (RESTORE_TEST, "postgres", "exec", "create"),
            ("system:admin", "postgres", "exec", "get"),
            (RESTORE_TEST, "postgres", "attach", "create"),
            (RESTORE_TEST, "default", "exec", "create"),
            ("system:serviceaccount:postgres:other", "postgres", "exec", "create"),
            (CNPG_OPERATOR, "cnpg-system", "exec", "create"),
            (CNPG_OPERATOR, "postgres", "attach", "create"),
        ]
        with tempfile.TemporaryDirectory() as directory:
            events_file = Path(directory) / "audit.jsonl"
            events_file.write_text(
                "".join(audit_event(i, *event) + "\n" for i, event in enumerate(events, 1)),
                encoding="utf-8",
            )

            result = validate(Path("--k8saudit-replay"), events_file)

        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        fired = [tuple(line.split("\t")[1:]) for line in result.stdout.splitlines()]
        self.assertEqual(
            fired,
            [(user, namespace, subresource) for user, namespace, subresource, _ in events[1:]],
        )

    def test_flagger_gets_secrets_only_in_tenant_namespaces(self) -> None:
        events = [
            (FLAGGER, "leitbild-testing", "get"),
            (FLAGGER, "leitbild-production", "get"),
            (FLAGGER, "leitbild-testing", "list"),
            (FLAGGER, "kube-system", "get"),
            ("system:serviceaccount:leitbild-testing:leitbild", "leitbild-testing", "get"),
        ]
        with tempfile.TemporaryDirectory() as directory:
            events_file = Path(directory) / "audit.jsonl"
            events_file.write_text(
                "".join(
                    secret_event(i, SecretRequest(*event)) + "\n"
                    for i, event in enumerate(events, 1)
                ),
                encoding="utf-8",
            )

            result = validate(Path("--k8saudit-replay"), events_file)

        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        fired = [tuple(line.split("\t")[:3]) for line in result.stdout.splitlines()]
        rule = "Baukit secret read by unexpected service account"
        self.assertEqual(
            fired,
            [(rule, user, namespace) for user, namespace, _ in events[2:]],
        )

    def test_cnpg_instances_get_only_postgres_secrets_of_their_namespace(self) -> None:
        tenant = "leitbild-production"
        instance = f"system:serviceaccount:{tenant}:leitbild-postgres"
        expected = [
            (instance, tenant, "get", f"leitbild-postgres-{suffix}")
            for suffix in (
                "ca",
                "server",
                "replication",
                "app",
                "superuser",
                "backup",
                "finops-app",
            )
        ]
        unexpected = [
            (instance, tenant, "get", "leitbild-config"),
            (instance, tenant, "list", "leitbild-postgres-ca"),
            (instance, "leitbild-testing", "get", "leitbild-postgres-ca"),
            (instance, tenant, "get", "leitbild-postgres-ca", "forbid"),
            (f"system:serviceaccount:{tenant}:leitbild", tenant, "get", "leitbild-postgres-app"),
        ]
        with tempfile.TemporaryDirectory() as directory:
            events_file = Path(directory) / "audit.jsonl"
            events_file.write_text(
                "".join(
                    secret_event(i, SecretRequest(*event)) + "\n"
                    for i, event in enumerate(expected + unexpected, 1)
                ),
                encoding="utf-8",
            )

            result = validate(Path("--k8saudit-replay"), events_file)

        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        fired = [tuple(line.split("\t")[1:3]) for line in result.stdout.splitlines()]
        self.assertEqual(fired, [event[:2] for event in unexpected])

    def test_tailscale_operator_and_proxies_read_only_their_own_secrets(self) -> None:
        operator = "system:serviceaccount:tailscale:operator"
        proxy = "system:serviceaccount:tailscale:ts-web-abcde"
        expected = [
            (operator, "tailscale", "get", "operator"),
            (operator, "tailscale", "list"),
            (operator, "tailscale", "watch"),
            (proxy, "tailscale", "get", "ts-web-abcde-0"),
        ]
        unexpected = [
            (operator, "postgres", "get", "postgres-cluster-app"),
            (proxy, "tailscale", "get", "operator"),
            (proxy, "tailscale", "list", "ts-web-abcde-0"),
            (proxy, "postgres", "get", "ts-web-abcde-0"),
            ("system:serviceaccount:tailscale:proxies", "tailscale", "get", "ts-web-abcde-0"),
            ("system:serviceaccount:tailscale:other", "tailscale", "get", "ts-web-abcde-0"),
        ]
        with tempfile.TemporaryDirectory() as directory:
            events_file = Path(directory) / "audit.jsonl"
            events_file.write_text(
                "".join(
                    secret_event(i, SecretRequest(*event)) + "\n"
                    for i, event in enumerate(expected + unexpected, 1)
                ),
                encoding="utf-8",
            )

            result = validate(Path("--k8saudit-replay"), events_file)

        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        fired = [tuple(line.split("\t")[1:3]) for line in result.stdout.splitlines()]
        self.assertEqual(fired, [event[:2] for event in unexpected])


class ImagePinTest(unittest.TestCase):
    def test_release_uses_the_validated_falco_image(self) -> None:
        manifest = tomllib.loads((REPO_ROOT / "deploy/tools.toml").read_text(encoding="utf-8"))
        image = manifest["images"]["falco"]
        tag = image.split(":", 1)[1]

        release = (FALCO_DIR / "helm-release.yaml").read_text(encoding="utf-8")

        self.assertIn(f'tag: "{tag}"', release)
        self.assertIn(f'tag: "{tag}"', K8SAUDIT_RELEASE.read_text(encoding="utf-8"))

    def test_k8saudit_plugin_is_pinned_by_digest(self) -> None:
        release = K8SAUDIT_RELEASE.read_text(encoding="utf-8")

        self.assertRegex(
            release,
            r"- ghcr\.io/falcosecurity/plugins/plugin/k8saudit:[0-9.]+@sha256:[a-f0-9]{64}\n",
        )
        self.assertRegex(release, r'repository: falcosecurity/falcoctl\n\s+tag: "[0-9.]+@sha256:')
        self.assertIn("indexes: []", release)


class OverlayRulesMountTest(unittest.TestCase):
    def rule_sources(self, release: Path, volume: str) -> list[dict[str, object]]:
        values = yaml.safe_load(release.read_text(encoding="utf-8"))["spec"]["values"]
        volumes = {item["name"]: item for item in values["mounts"]["volumes"]}
        return [source["configMap"] for source in volumes[volume]["projected"]["sources"]]

    def test_each_release_mounts_an_optional_overlay_config_map(self) -> None:
        releases = {
            "falco-k8saudit-overlay-rules": (K8SAUDIT_RELEASE, "k8saudit-rules"),
            "falco-overlay-rules": (FALCO_DIR / "helm-release.yaml", "baukit-rules"),
        }

        for overlay, (release, volume) in releases.items():
            with self.subTest(overlay):
                sources = self.rule_sources(release, volume)
                self.assertIn({"name": overlay, "optional": True}, sources)


def macro_condition(text: str, name: str) -> str:
    match = re.search(
        rf"^- macro: {name}\n  condition: (>\n(?:    .*\n)+|.*\n)", text, re.MULTILINE
    )
    if match is None:
        raise AssertionError(f"macro {name} not found")
    return " ".join(match.group(1).removeprefix(">").split())


def rule_condition(text: str, name: str) -> str:
    match = re.search(
        rf"^- rule: {re.escape(name)}\n(?:  .*\n)*?  condition: >\n((?:    .*\n)+)",
        text,
        re.MULTILINE,
    )
    if match is None:
        raise AssertionError(f"rule {name} not found")
    return " ".join(match.group(1).split())


CONDITION_TOKEN = re.compile(r'"[^"]*"|\'[^\']*\'|[(),]|[^\s(),"\']+')
OPERATORS = {"=", "!=", "startswith", "in", "exists"}
NETWORK_FIELDS = {"fd.net", "fd.snet"}


class FalcoDefinitions(NamedTuple):
    macros: dict[str, str]
    lists: dict[str, list[str]]


NO_DEFINITIONS = FalcoDefinitions({}, {})


def falco_definitions(*rules_texts: str) -> FalcoDefinitions:
    macros: dict[str, str] = {}
    lists: dict[str, list[str]] = {}
    for text in rules_texts:
        for item in yaml.safe_load(text):
            if "override" in item:
                continue
            if "macro" in item:
                macros[item["macro"]] = item["condition"]
            elif "list" in item:
                lists[item["list"]] = [str(value) for value in item["items"]]
    return FalcoDefinitions(macros, lists)


QUOTES = ('"', "'")


def unquote(value: str) -> str:
    quote = value[:1]
    if quote in QUOTES and len(value) > 1 and value.endswith(quote):
        return value[1:-1]
    return value


def compare(actual: str | None, operator: str, expected: str) -> bool:
    if actual is None:
        return False
    if operator == "=":
        return actual == expected
    if operator == "!=":
        return actual != expected
    return actual.startswith(expected)


class ConditionEvaluator:
    """Evaluates the subset of Falco's condition language the baukit rules use on one event.

    As in Falco, a field the event lacks fails every comparison, not binds tighter than and, and
    and binds tighter than or. A term this subset does not know raises instead of guessing.
    """

    def __init__(self, definitions: FalcoDefinitions, event: dict[str, str]) -> None:
        self.definitions = definitions
        self.event = event

    def evaluate(self, condition: str) -> bool:
        tokens = CONDITION_TOKEN.findall(condition)
        value, position = self.disjunction(tokens, 0)
        if position != len(tokens):
            raise AssertionError(f"unparsed condition: {condition}")
        return value

    def disjunction(self, tokens: list[str], position: int) -> tuple[bool, int]:
        value, position = self.conjunction(tokens, position)
        while position < len(tokens) and tokens[position] == "or":
            right, position = self.conjunction(tokens, position + 1)
            value = value or right
        return value, position

    def conjunction(self, tokens: list[str], position: int) -> tuple[bool, int]:
        value, position = self.negation(tokens, position)
        while position < len(tokens) and tokens[position] == "and":
            right, position = self.negation(tokens, position + 1)
            value = value and right
        return value, position

    def negation(self, tokens: list[str], position: int) -> tuple[bool, int]:
        if tokens[position] != "not":
            return self.term(tokens, position)
        value, position = self.negation(tokens, position + 1)
        return not value, position

    def term(self, tokens: list[str], position: int) -> tuple[bool, int]:
        token = tokens[position]
        if token == "(":
            value, position = self.disjunction(tokens, position + 1)
            if tokens[position] != ")":
                raise AssertionError(f"unbalanced parentheses at {tokens[position:]}")
            return value, position + 1
        operator = tokens[position + 1] if position + 1 < len(tokens) else ""
        if operator in OPERATORS:
            return self.comparison(tokens, position)
        if token not in self.definitions.macros:
            raise AssertionError(f"no macro {token} and no known operator after it")
        return self.evaluate(self.definitions.macros[token]), position + 1

    def comparison(self, tokens: list[str], position: int) -> tuple[bool, int]:
        if tokens[position] in NETWORK_FIELDS:
            return self.network_comparison(tokens, position)
        actual = self.event.get(tokens[position])
        operator = tokens[position + 1]
        if operator == "exists":
            return actual is not None, position + 2
        if operator == "in":
            expected, position = self.values(tokens, position + 2)
            return actual in expected, position
        return compare(actual, operator, unquote(tokens[position + 2])), position + 3

    def network_comparison(self, tokens: list[str], position: int) -> tuple[bool, int]:
        """Network fields hold the event's IP address and match a CIDR that contains it."""
        actual = self.event.get(tokens[position])
        operator = tokens[position + 1]
        if operator == "in":
            networks, position = self.values(tokens, position + 2)
        else:
            networks, position = {unquote(tokens[position + 2])}, position + 3
        if actual is None:
            return False, position
        address = ipaddress.ip_address(actual)
        inside = any(address in ipaddress.ip_network(network) for network in networks)
        return (not inside if operator == "!=" else inside), position

    def values(self, tokens: list[str], position: int) -> tuple[set[str], int]:
        if tokens[position] != "(":
            raise AssertionError(f"in needs a parenthesized list at {tokens[position:]}")
        expected: set[str] = set()
        position += 1
        while tokens[position] != ")":
            if tokens[position] != ",":
                expected |= self.expand(tokens[position])
            position += 1
        return expected, position + 1

    def expand(self, item: str) -> set[str]:
        if item not in self.definitions.lists:
            return {unquote(item)}
        return {value for nested in self.definitions.lists[item] for value in self.expand(nested)}


def matches(
    condition: str, event: dict[str, str], definitions: FalcoDefinitions = NO_DEFINITIONS
) -> bool:
    return ConditionEvaluator(definitions, event).evaluate(condition)


def config_maps(rendered: str) -> dict[str, str]:
    found = {}
    for document in re.split(r"^---$", rendered, flags=re.MULTILINE):
        name = re.search(r"^  name: (\S+)$", document, re.MULTILINE)
        if re.search(r"^kind: ConfigMap$", document, re.MULTILINE) and name:
            found[name.group(1)] = document
    return found


def kustomize_build(directory: Path) -> str:
    tools = REPO_ROOT / ".tools/bin/kustomize"
    binary = str(tools) if os.access(tools, os.X_OK) else shutil.which("kustomize")
    if binary is None:
        raise AssertionError("kustomize missing; run scripts/install-deploy-tools.sh")
    result = PROCESS_RUNNER.run_process(
        [binary, "build", str(directory)], capture_output=True, text=True
    )
    if result.returncode != 0:
        raise AssertionError(result.stderr)
    return result.stdout


class RuleMatchingTest(unittest.TestCase):
    def test_upstream_rules_cannot_shadow_baukit_rules(self) -> None:
        release = (FALCO_DIR / "helm-release.yaml").read_text(encoding="utf-8")

        self.assertRegex(release, r"\n    falco:\n(?:      .*\n)*?      rule_matching: all\n")


class SharedKernelFilterTest(unittest.TestCase):
    def test_base_watches_host_processes(self) -> None:
        rules = BAUKIT_RULES.read_text(encoding="utf-8")
        condition = macro_condition(rules, "baukit_shared_kernel")

        self.assertEqual(condition, "(never_true)")

    def test_composed_platform_keeps_the_base_default(self) -> None:
        rendered = kustomize_build(PLATFORM_DIR / "overlays/everything")

        maps = config_maps(rendered)
        base = maps["falco-baukit-rules"]
        self.assertIn("baukit_shared_kernel\n      condition: (never_true)", base)
        self.assertNotIn("falco-overlay-rules", maps)

    def test_local_component_turns_the_filter_on(self) -> None:
        rendered = kustomize_build(PLATFORM_DIR / "overlays/local/components/falco")

        overlay = config_maps(rendered)["falco-overlay-rules"]
        self.assertIn("  namespace: falco", overlay)
        self.assertRegex(
            overlay,
            r"- macro: baukit_shared_kernel\n\s+condition: \(evt\.num >= 0\)\n"
            r"\s+override:\n\s+condition: replace",
        )


class RuntimeExecTest(unittest.TestCase):
    rules = BAUKIT_RULES.read_text(encoding="utf-8")

    def test_an_exec_with_a_lost_parent_still_counts(self) -> None:
        # Upstream container_entrypoint is "not proc.pname exists or proc.pname in (runc, ...)".
        condition = macro_condition(self.rules, "baukit_runtime_exec")

        self.assertIn("container_entrypoint", condition)
        self.assertNotIn("pname", condition)

    def test_runc_init_from_its_memfd_clone_is_excluded(self) -> None:
        # Fields of the 0.36.1 platform e2e event (2026-12-02): "6 init", parent runc.
        condition = macro_condition(self.rules, "baukit_runc_init")
        base = {"proc.name": "6", "proc.pname": "runc", "proc.args": "init"}

        for exe in ("runc", "/proc/self/fd/6"):
            with self.subTest(exe=exe):
                self.assertTrue(matches(condition, {**base, "proc.exe": exe}))
        memfd = {**base, "proc.exe": "6", "proc.exepath": "memfd:runc_cloned:/proc/self/exe"}
        self.assertTrue(matches(condition, memfd))

    def test_a_command_started_by_an_exec_is_not_runc_init(self) -> None:
        condition = macro_condition(self.rules, "baukit_runc_init")
        exec_events = {
            "sh": {
                "proc.exe": "sh",
                "proc.exepath": "/bin/sh",
                "proc.pname": "runc",
                "proc.args": "",
            },
            "sh named init": {
                "proc.exe": "/bin/sh",
                "proc.exepath": "/bin/sh",
                "proc.pname": "runc",
                "proc.args": "init",
            },
            "fd exec outside runc": {
                "proc.exe": "/proc/self/fd/6",
                "proc.exepath": "memfd:payload",
                "proc.pname": "sh",
                "proc.args": "init",
            },
        }

        for name, event in exec_events.items():
            with self.subTest(name):
                self.assertFalse(matches(condition, event))

    def test_serving_container_rule_skips_only_runc_init(self) -> None:
        condition = rule_condition(self.rules, "Baukit unexpected process in api or worker")

        self.assertEqual(
            condition,
            "spawned_process and baukit_serving_container and proc.vpid != 1"
            " and not baukit_runc_init",
        )

    def test_cnpg_exceptions_name_each_process(self) -> None:
        child = macro_condition(self.rules, "baukit_cnpg_instance_manager_child")
        exec_ = macro_condition(self.rules, "baukit_cnpg_runtime_exec")

        self.assertIn("k8s.ns.name = postgres", child)
        self.assertIn("container.image.repository = ghcr.io/cloudnative-pg/postgresql", child)
        self.assertEqual(
            set(re.findall(r"proc\.name = (\S+?)\)?(?:\s|$)", child)),
            {"pg_isready", "sh", "barman-cloud-wa"},
        )
        self.assertIn('proc.cmdline startswith "sh -c -- /controller/manager wal-archive "', child)
        self.assertEqual(
            set(re.findall(r'proc\.cmdline (?:=|startswith) "([^"]+)"', exec_)),
            {"manager backup ", "manager healthcheck unix"},
        )

    def test_barman_plugin_exception_names_only_the_sidecar_scripts(self) -> None:
        plugin = macro_condition(self.rules, "baukit_cnpg_plugin_child")
        exec_ = macro_condition(self.rules, "baukit_cnpg_runtime_exec")

        self.assertIn("or baukit_cnpg_plugin_child", exec_)
        self.assertIn("k8s.ns.name = postgres", plugin)
        sidecar = "ghcr.io/cloudnative-pg/plugin-barman-cloud-sidecar"
        self.assertIn(f"container.image.repository = {sidecar}", plugin)
        self.assertIn("container.name = plugin-barman-cloud", plugin)
        self.assertEqual(
            set(re.findall(r"proc\.name = (\S+)", plugin)), {"barman-cloud-ba", "barman-cloud-wa"}
        )
        self.assertEqual(
            set(re.findall(r'proc\.cmdline startswith "[^ ]+ /venv/bin/([^"]+)"', plugin)),
            {
                "barman-cloud-backup-list ",
                "barman-cloud-backup-delete ",
                "barman-cloud-wal-archive ",
            },
        )
        self.assertNotRegex(plugin, r"proc\.name (=|in) \(?sh")

    def test_recovery_exception_names_only_the_instance_bootstrap_processes(self) -> None:
        recovery = macro_condition(self.rules, "baukit_cnpg_recovery_child")
        exec_ = macro_condition(self.rules, "baukit_cnpg_runtime_exec")

        self.assertIn("or baukit_cnpg_recovery_child", exec_)
        self.assertIn("k8s.ns.name = postgres", recovery)
        self.assertIn("k8s.pod.label[cnpg.io/podRole] = instance", recovery)
        self.assertRegex(
            recovery, r"container\.name = bootstrap-instance\s+and proc\.name = pg_ctl\b"
        )
        self.assertEqual(
            set(re.findall(r"proc\.name = (\S+)", recovery)),
            {"barman-cloud-wa", "barman-cloud-re", "pg_ctl"},
        )
        self.assertEqual(
            set(re.findall(r'proc\.cmdline startswith "[^ ]+ ([^"]+)"', recovery)),
            {
                "/venv/bin/barman-cloud-wal-restore ",
                "/venv/bin/barman-cloud-restore ",
                "-D /var/lib/postgresql/data/pgdata ",
            },
        )
        self.assertNotRegex(recovery, r"proc\.name (=|in) \(?sh")

    def test_flux_exception_names_only_git_in_kustomize_controller(self) -> None:
        child = macro_condition(self.rules, "baukit_flux_controller_child")

        self.assertEqual(
            set(re.findall(r"(\S+) = (\S+?)\)?(?:\s|$)", child)),
            {
                ("(k8s.ns.name", "flux-system"),
                ("container.image.repository", "ghcr.io/fluxcd/kustomize-controller"),
                ("proc.name", "git"),
            },
        )
        self.assertEqual(child.count(" and "), 2)
        self.assertNotIn(" or ", child)
        self.assertNotIn("source-controller", child)
        self.assertNotIn("sh", re.findall(r"proc\.name = (\S+?)\)?(?:\s|$)", child))

    def test_protected_exec_rule_excludes_the_flux_controller_git_children(self) -> None:
        rule = self.rules.split("- rule: Baukit exec into protected platform namespace", 1)[1]
        condition = rule.split("  output:", 1)[0]

        self.assertIn("and not baukit_flux_controller_child", condition)
        self.assertIn("baukit_runtime_exec", condition)

    def test_kyverno_exception_names_only_the_legacy_policy_check(self) -> None:
        check = macro_condition(self.rules, "baukit_kyverno_legacy_check")
        rule = self.rules.split("- rule: Baukit exec into protected platform namespace", 1)[1]
        condition = rule.split("  output:", 1)[0]

        self.assertIn("k8s.ns.name = kyverno", check)
        self.assertIn("container.image.repository = reg.kyverno.io/kyverno/kyverno-cli", check)
        self.assertIn('proc.cmdline = "kubectl-kyverno check-legacy-policies"', check)
        self.assertNotIn("startswith", check)
        self.assertNotIn(" or ", check)
        self.assertIn("and not baukit_kyverno_legacy_check", condition)

    def test_kyverno_chart_test_exception_names_only_the_rendered_test_commands(self) -> None:
        check = macro_condition(self.rules, "baukit_kyverno_chart_test")
        rule = self.rules.split("- rule: Baukit exec into protected platform namespace", 1)[1]
        condition = rule.split("  output:", 1)[0]
        commands = self.rules.split("- list: baukit_kyverno_chart_test_commands", 1)[1]
        commands = commands.split("\n\n", 1)[0]
        items = re.findall(r"^    - '\"(.+)\"'$", commands, re.MULTILINE)

        self.assertIn("k8s.ns.name = kyverno", check)
        self.assertIn("container.image.repository = ghcr.io/kyverno/readiness-checker", check)
        self.assertIn("container.name = test", check)
        self.assertIn("proc.cmdline in (baukit_kyverno_chart_test_commands)", check)
        self.assertNotIn("startswith", check)
        self.assertNotIn(" or ", check)
        self.assertEqual(len(items), 5, commands)
        for item in items:
            self.assertTrue(item.startswith("readiness-check check-http "), item)
            self.assertIn("--namespace=kyverno ", item)
        self.assertIn("and not baukit_kyverno_chart_test", condition)


def upstream_falco_rules() -> str:
    image = tomllib.loads((REPO_ROOT / "deploy/tools.toml").read_text(encoding="utf-8"))["images"][
        "falco"
    ]
    reference = f"docker.io/{image.split(':', 1)[0]}@{image.split('@', 1)[1]}"
    result = PROCESS_RUNNER.run_process(
        ["docker", "run", "--rm", "--network", "none", "--entrypoint", "cat"]
        + [reference, "/etc/falco/falco_rules.yaml"],
        capture_output=True,
        text=True,
    )
    if result.returncode != 0:
        raise AssertionError(result.stderr)
    return result.stdout


NOISE_APPEND = {"condition": "and not baukit_known_noise", "override": {"condition": "append"}}


def top_level_or(condition: str) -> bool:
    depth = 0
    for token in re.findall(r"\(|\)|\bor\b", condition):
        if token == "(":
            depth += 1
        elif token == ")":
            depth -= 1
        elif depth == 0:
            return True
    return False


class KnownNoiseFilterTest(unittest.TestCase):
    """The shared-kernel filter reaches every upstream rule the pinned image loads."""

    @classmethod
    def setUpClass(cls) -> None:
        cls.upstream = [
            item
            for item in yaml.safe_load(upstream_falco_rules())
            if "rule" in item and item.get("enabled", True)
        ]
        cls.appended = {
            item["rule"]
            for item in yaml.safe_load(BAUKIT_RULES.read_text(encoding="utf-8"))
            if "rule" in item and {key: item.get(key) for key in NOISE_APPEND} == NOISE_APPEND
        }

    def test_every_enabled_upstream_rule_drops_known_noise(self) -> None:
        missing = [item["rule"] for item in self.upstream if item["rule"] not in self.appended]

        self.assertEqual(missing, [])

    def test_the_append_binds_to_the_whole_upstream_condition(self) -> None:
        # Falco appends the text without parentheses, so a top-level or would escape the filter.
        loose = [item["rule"] for item in self.upstream if top_level_or(item["condition"])]

        self.assertEqual(loose, [])

    def test_known_noise_is_only_foreign_host_events_and_falco_itself(self) -> None:
        rules = BAUKIT_RULES.read_text(encoding="utf-8")

        self.assertEqual(
            macro_condition(rules, "baukit_known_noise"),
            "(baukit_foreign_host_event or baukit_falco_self)",
        )
        self.assertEqual(
            macro_condition(rules, "baukit_foreign_host_event"),
            "(baukit_shared_kernel and not baukit_cluster_pod)",
        )
        self.assertEqual(
            macro_condition(rules, "baukit_falco_self"),
            "(k8s.ns.name = falco and container.name = falco and fd.name = /var/log/apk.log)",
        )


PROTECTED_EXEC_RULE = "Baukit exec into protected platform namespace"
POSTGRES_PROCESS = {
    "evt.type": "execve",
    "k8s.ns.name": "postgres",
    "k8s.pod.name": "postgres-cluster-1",
    "container.name": "postgres",
    "container.image.repository": "ghcr.io/cloudnative-pg/postgresql",
}
# The instance manager is PID 1 of the postgres container and leads process group 1 there.
INSTANCE_MANAGER_CHILD = {
    **POSTGRES_PROCESS,
    "proc.pgid": "2650",
    "proc.vpgid": "1",
}
PG_CTL_STOP = {
    "proc.name": "pg_ctl",
    "proc.cmdline": "pg_ctl -D /var/lib/postgresql/data/pgdata -m smart stop -w -t 180",
    "proc.pid": "2771",
}
# runc calls setsid() before it starts the exec'd command, which leads its own process group.
PROTECTED_EXEC = {
    **POSTGRES_PROCESS,
    "proc.name": "sh",
    "proc.cmdline": "sh -c echo falco-e2e-protected-exec",
    "proc.pid": "4200",
    "proc.pgid": "4200",
    "proc.vpgid": "57",
}


class ProtectedExecTest(unittest.TestCase):
    """Runs the protected exec rule over process starts as Falco reported them.

    Falco reads pid, pgid and vpgid from the execve event. It takes proc.pname and proc.vpid from
    its thread table, which on a shared-kernel cluster loses parents and mixes them up, and then
    reports the host pid as proc.vpid.
    """

    definitions: FalcoDefinitions
    condition: str

    @classmethod
    def setUpClass(cls) -> None:
        rules = BAUKIT_RULES.read_text(encoding="utf-8")
        cls.definitions = falco_definitions(upstream_falco_rules(), rules)
        cls.condition = next(
            item["condition"]
            for item in yaml.safe_load(rules)
            if item.get("rule") == PROTECTED_EXEC_RULE
        )

    def fires(self, event: dict[str, str]) -> bool:
        leader = str(event["proc.pid"] == event["proc.pgid"]).lower()
        return matches(self.condition, {**event, "proc.is_pgid_leader": leader}, self.definitions)

    def test_a_child_of_the_instance_manager_with_a_lost_parent_is_not_an_exec(self) -> None:
        # Full gate 2026-12-10: CNPG's instance manager stops PostgreSQL with pg_ctl on SIGTERM
        # (TryShuttingDownSmartFast, smartShutdownTimeout 180) and Falco had lost the parent.
        event = {
            **INSTANCE_MANAGER_CHILD,
            **PG_CTL_STOP,
            "k8s.pod.name": "postgres-cluster-restore-test-1",
            "proc.vpid": "2771",
        }

        self.assertFalse(self.fires(event))

    def test_backup_children_with_a_lost_parent_are_not_execs(self) -> None:
        # Lab, 2026-12-11: after a Falco restart, barman-cloud-backup in the plugin sidecar and
        # pg_controldata in postgres, both children of their container's main process.
        events = {
            "pg_controldata": {
                **INSTANCE_MANAGER_CHILD,
                "proc.name": "pg_controldata",
                "proc.cmdline": "pg_controldata /var/lib/postgresql/data/pgdata",
                "proc.pid": "3120",
                "proc.vpid": "3120",
            },
            "barman-cloud-backup": {
                **POSTGRES_PROCESS,
                "container.name": "plugin-barman-cloud",
                "container.image.repository": "ghcr.io/cloudnative-pg/plugin-barman-cloud-sidecar",
                "proc.name": "barman-cloud-ba",
                "proc.cmdline": "barman-cloud-ba /venv/bin/barman-cloud-backup --name backup-1",
                "proc.pid": "3188",
                "proc.pgid": "2702",
                "proc.vpgid": "1",
                "proc.vpid": "3188",
            },
        }

        for name, event in events.items():
            with self.subTest(name):
                self.assertFalse(self.fires(event))

    def test_a_child_whose_parent_falco_names_runc_is_not_an_exec(self) -> None:
        event = {**INSTANCE_MANAGER_CHILD, **PG_CTL_STOP, "proc.vpid": "88", "proc.pname": "runc"}

        self.assertFalse(self.fires(event))

    def test_a_container_entrypoint_with_a_lost_thread_is_not_an_exec(self) -> None:
        event = {
            **POSTGRES_PROCESS,
            "proc.name": "manager",
            "proc.cmdline": "manager instance run --status-port-tls --log-level=info",
            "proc.pid": "2650",
            "proc.pgid": "2650",
            "proc.vpgid": "1",
            "proc.vpid": "2650",
        }

        self.assertFalse(self.fires(event))

    def test_a_kubectl_exec_fires_whatever_falco_knows_of_its_parent(self) -> None:
        parents = {
            "runc": {"proc.pname": "runc", "proc.vpid": "57"},
            "lost": {"proc.vpid": "4200"},
            "shim after runc exited": {"proc.pname": "containerd-shim", "proc.vpid": "57"},
        }

        for name, parent in parents.items():
            with self.subTest(name):
                self.assertTrue(self.fires({**PROTECTED_EXEC, **parent}))

    def test_an_exec_of_the_instance_manager_command_fires(self) -> None:
        event = {**PROTECTED_EXEC, **PG_CTL_STOP, "proc.pgid": "2771", "proc.vpid": "57"}

        self.assertTrue(self.fires(event))


TOKEN_RULE = "Baukit service account token access in app container"
TOKEN_PATH = "/var/run/secrets/kubernetes.io/serviceaccount/token"
WORKER_TOKEN_READ = {
    "evt.type": "openat",
    "container.id": "3f2a9c1d7b6e",
    "k8s.ns.name": "bauvisite-executor",
    "k8s.pod.label[baukit.dev/process]": "worker",
    "proc.name": "worker",
    "fs.path.name": TOKEN_PATH,
}


class ServiceAccountTokenRuleTest(unittest.TestCase):
    definitions: FalcoDefinitions
    condition: str

    @classmethod
    def setUpClass(cls) -> None:
        rules = BAUKIT_RULES.read_text(encoding="utf-8")
        cls.definitions = falco_definitions(upstream_falco_rules(), rules)
        cls.condition = next(
            item["condition"] for item in yaml.safe_load(rules) if item.get("rule") == TOKEN_RULE
        )

    def fires(self, event: dict[str, str]) -> bool:
        return matches(self.condition, event, self.definitions)

    def test_a_token_read_without_the_label_fires(self) -> None:
        self.assertTrue(self.fires(WORKER_TOKEN_READ))

    def test_a_labelled_workload_reads_its_service_account_files(self) -> None:
        declared = {
            **WORKER_TOKEN_READ,
            "k8s.pod.label[baukit.dev/service-account-token]": "mounted",
        }

        for path in (TOKEN_PATH, "/run/secrets/kubernetes.io/serviceaccount/ca.crt"):
            with self.subTest(path):
                self.assertFalse(self.fires({**declared, "fs.path.name": path}))

    def test_the_label_covers_neither_shells_other_values_nor_other_paths(self) -> None:
        declared = {
            **WORKER_TOKEN_READ,
            "k8s.pod.label[baukit.dev/service-account-token]": "mounted",
        }
        events = {
            "shell": {**declared, "proc.name": "sh"},
            "other label value": {
                **declared,
                "k8s.pod.label[baukit.dev/service-account-token]": "true",
            },
            "other path": {
                **declared,
                "fs.path.name": "/var/run/secrets/kubernetes.io/serviceaccount/..data/token",
            },
        }

        for name, event in events.items():
            with self.subTest(name):
                self.assertTrue(self.fires(event))


MIGRATION_RULE = "Baukit migration outbound connection"
MIGRATE_CONNECT = {
    "evt.type": "connect",
    "fd.typechar": "4",
    "container.id": "8c1d0e2f4a6b",
    "k8s.ns.name": "redemut-production",
    "k8s.pod.label[baukit.dev/process]": "migrate",
    "proc.name": "migrate",
}


class MigrationConnectionRuleTest(unittest.TestCase):
    definitions: FalcoDefinitions
    condition: str

    @classmethod
    def setUpClass(cls) -> None:
        rules = BAUKIT_RULES.read_text(encoding="utf-8")
        cls.definitions = falco_definitions(upstream_falco_rules(), rules)
        cls.condition = next(
            item["condition"]
            for item in yaml.safe_load(rules)
            if item.get("rule") == MIGRATION_RULE
        )

    def fires(self, address: str, port: str) -> bool:
        event = {**MIGRATE_CONNECT, "fd.net": address, "fd.snet": address, "fd.rport": port}
        return matches(self.condition, event, self.definitions)

    def test_otlp_to_a_cluster_ip_is_expected(self) -> None:
        for port in ("4317", "4318"):
            with self.subTest(port):
                self.assertFalse(self.fires("10.43.165.79", port))

    def test_otlp_ports_outside_the_service_cidr_and_other_ports_fire(self) -> None:
        connections = {
            "public collector": ("203.0.113.7", "4317"),
            "pod IP": ("10.42.0.31", "4317"),
            "other ClusterIP port": ("10.43.165.79", "443"),
        }

        for name, (address, port) in connections.items():
            with self.subTest(name):
                self.assertTrue(self.fires(address, port))

    def test_postgres_and_dns_stay_expected(self) -> None:
        self.assertFalse(self.fires("10.43.20.5", "5432"))
        self.assertFalse(self.fires("10.43.0.10", "53"))


if __name__ == "__main__":
    unittest.main()
