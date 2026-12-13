#!/usr/bin/env python3
"""Prove with Z3 that the platform RBAC and the Kyverno RBAC policies admit no forbidden grant.

S-01: tenant RBAC.

Each query asks Z3 for a counterexample. unsat means none exists, so the property holds for every
request and every Role the policies admit, not only for the test cases in kyverno-policies/tests.

Static queries read the RBAC objects committed under deploy/platform. Admission queries encode the
Kyverno policies by hand. A Role passes a policy only when every rule passes and grants a request
when one rule grants it, so a one-rule Role is a counterexample whenever any Role is. The policies
skip the update of a Role in deletion whose rules did not change. That admits no new grant, so the
encoding leaves the match condition out. Each encoded
policy pins the sha256 of its spec: an edit to the policy fails the check until the encoding is
updated to match.

Guards: deploy/platform/kyverno-policies/policies/restrict-rbac-escalation.yaml
Mutant: deploy/platform/kyverno-policies/policies/restrict-rbac-escalation.yaml: `== ""` -> `!= ""`
Synced: 9681784129fe6e70b71f73a3a0894abcea591a26
"""

from __future__ import annotations

import argparse
import hashlib
import importlib.util
import json
import re
import sys
from collections.abc import Callable, Iterable
from dataclasses import dataclass
from pathlib import Path
from types import ModuleType

import z3

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[3]


def load_helm_yaml() -> ModuleType:
    path = HERE.parent / "helm_yaml.py"
    spec = importlib.util.spec_from_file_location("helm_yaml", path)
    if spec is None or spec.loader is None:
        raise ImportError(f"cannot load {path}")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


helm_yaml = load_helm_yaml()

PLATFORM = ROOT / "deploy/platform"
CHART = ROOT / "deploy/chart"
POLICIES = PLATFORM / "kyverno-policies/policies"
SKIPPED_DIRS = {"tests", "e2e", "fixtures", "lint"}
RBAC_KIND = re.compile(r"^kind: (Cluster)?Role(Binding)?\s*$", re.MULTILINE)
RBAC_GROUP = "rbac.authorization.k8s.io"
AUTH_GROUP = "authentication.k8s.io"
AGGREGATE_LABELS = tuple(
    f"rbac.authorization.k8s.io/aggregate-to-{role}" for role in ("admin", "edit", "view")
)
SYSTEM_NAMESPACES = ("kube-system", "kube-public", "kube-node-lease", "kyverno", "flux-system")
CLUSTER_ADMIN_NAMESPACES = ("kube-system", "flux-system")
EXEMPT_ROLE_NAMES = ("cluster-admin", "admin", "edit", "view")
ESCALATION_VERBS = ("escalate", "bind", "impersonate")
IMPERSONATION_RESOURCES = ("users", "groups", "serviceaccounts", "userextras", "uids")
ESCALATION_RESOURCES = ("roles", "clusterroles", *IMPERSONATION_RESOURCES)
POLICY_PINS = {
    "restrict-rbac-escalation": "9096946c311710b13f087190c237f26598ba3b8294505d94eced036275cfe020",
}


@dataclass(frozen=True)
class Source:
    path: str
    document: dict


@dataclass(frozen=True)
class Finding:
    query: str
    detail: str


@dataclass(frozen=True)
class Request:
    group: z3.ExprRef
    resource: z3.ExprRef
    verb: z3.ExprRef


def text(value: str) -> z3.ExprRef:
    return z3.StringVal(value)


def fresh_request(prefix: str) -> Request:
    return Request(
        z3.String(f"{prefix}_group"), z3.String(f"{prefix}_resource"), z3.String(f"{prefix}_verb")
    )


def one_of(term: z3.ExprRef, values: Iterable[str]) -> z3.BoolRef:
    return z3.Or([term == text(value) for value in values])


def rule_grants(rule: dict, request: Request) -> z3.BoolRef:
    """Kubernetes RBAC: a rule grants a request when each list holds the value or "*"."""
    groups = rule.get("apiGroups") or []
    resources = rule.get("resources") or []
    verbs = rule.get("verbs") or []
    return z3.And(
        z3.BoolVal(True) if "*" in groups else one_of(request.group, groups),
        z3.BoolVal(True) if "*" in resources else one_of(request.resource, resources),
        z3.BoolVal(True) if "*" in verbs else one_of(request.verb, verbs),
    )


def forbidden_for_tenants(request: Request) -> z3.BoolRef:
    return z3.Or(
        z3.And(request.group == text(""), request.resource == text("secrets")),
        escalation_request(request),
        z3.And(request.group == text(""), request.resource == text("nodes/proxy")),
    )


def escalation_request(request: Request) -> z3.BoolRef:
    return z3.Or(
        z3.And(
            one_of(request.verb, ("escalate", "bind")),
            request.group == text(RBAC_GROUP),
            one_of(request.resource, ("roles", "clusterroles")),
        ),
        z3.And(
            request.verb == text("impersonate"),
            one_of(request.group, ("", AUTH_GROUP)),
            one_of(request.resource, IMPERSONATION_RESOURCES),
        ),
    )


def describe(model: z3.ModelRef, request: Request) -> str:
    parts = (
        model.eval(term, model_completion=True)
        for term in (request.verb, request.group, request.resource)
    )
    verb, group, resource = (part.as_string() for part in parts)
    return f"{verb} {resource} in API group {group!r}"


def solve(constraint: z3.BoolRef) -> z3.ModelRef | None:
    solver = z3.Solver()
    solver.add(constraint)
    if solver.check() == z3.sat:
        return solver.model()
    return None


def rbac_sources(roots: Iterable[Path]) -> list[Source]:
    paths = [
        path
        for root in roots
        for path in sorted(root.rglob("*.yaml"))
        if not SKIPPED_DIRS & set(path.relative_to(root).parts)
        and RBAC_KIND.search(path.read_text())
    ]
    sources: list[Source] = []
    for path in paths:
        documents = helm_yaml.parse_documents(helm_yaml.split_documents(path.read_text()))
        shown = path.relative_to(ROOT) if path.is_relative_to(ROOT) else path
        sources.extend(Source(str(shown), document) for document in documents if document)
    return sources


def aggregated_tenant_roles(sources: Iterable[Source]) -> list[Source]:
    return [
        source
        for source in sources
        if source.document.get("kind") == "ClusterRole"
        and any(
            (source.document.get("metadata", {}).get("labels") or {}).get(label) == "true"
            for label in AGGREGATE_LABELS
        )
    ]


def query_aggregated_roles(sources: list[Source]) -> list[Finding]:
    """Q1: no ClusterRole aggregated into admin, edit or view grants a tenant a forbidden request.

    Every tenant namespace binds admin to its flux-reconciler, so these rules reach every tenant.
    """
    findings = []
    for source in aggregated_tenant_roles(sources):
        request = fresh_request("q1")
        grants = z3.Or(
            [rule_grants(rule, request) for rule in source.document.get("rules") or []]
            or [z3.BoolVal(False)]
        )
        model = solve(z3.And(grants, forbidden_for_tenants(request)))
        if model is not None:
            name = source.document.get("metadata", {}).get("name", "?")
            findings.append(
                Finding(
                    "aggregated-roles",
                    f"{source.path}: ClusterRole {name} gives tenants {describe(model, request)}",
                )
            )
    return findings


def query_static_cluster_admin(sources: list[Source]) -> list[Finding]:
    """Q4: no committed binding gives cluster-admin to a subject outside the system namespaces."""
    findings = []
    for source in sources:
        document = source.document
        role_ref = document.get("roleRef") or {}
        if role_ref.get("kind") != "ClusterRole" or role_ref.get("name") != "cluster-admin":
            continue
        for subject in document.get("subjects") or []:
            if not admin_subject_allowed(subject):
                findings.append(
                    Finding("cluster-admin", f"{source.path}: binds cluster-admin to {subject}")
                )
    return findings


def admin_subject_allowed(subject: dict) -> bool:
    if subject.get("kind") == "Group" and subject.get("name") == "system:masters":
        return True
    return (
        subject.get("kind") == "ServiceAccount"
        and subject.get("namespace", "") in CLUSTER_ADMIN_NAMESPACES
    )


def policy_spec_digest(name: str) -> str:
    document = helm_yaml.parse_documents([(POLICIES / f"{name}.yaml").read_text()])[0]
    canonical = json.dumps(document.get("spec"), sort_keys=True, separators=(",", ":"))
    return hashlib.sha256(canonical.encode()).hexdigest()


def query_policy_pins() -> list[Finding]:
    findings = []
    for name, pinned in POLICY_PINS.items():
        actual = policy_spec_digest(name)
        if actual != pinned:
            findings.append(
                Finding(
                    "policy-pin",
                    f"{name}.yaml changed (spec sha256 {actual}):"
                    " update its encoding in check.py, then the pin",
                )
            )
    return findings


@dataclass(frozen=True)
class SymbolicRule:
    """One rule of an admitted Role. Each list is a set of strings, so it may hold "*"."""

    groups: z3.ArrayRef
    resources: z3.ArrayRef
    verbs: z3.ArrayRef

    @staticmethod
    def fresh(prefix: str) -> SymbolicRule:
        sort = z3.ArraySort(z3.StringSort(), z3.BoolSort())
        return SymbolicRule(
            z3.Const(f"{prefix}_groups", sort),
            z3.Const(f"{prefix}_resources", sort),
            z3.Const(f"{prefix}_verbs", sort),
        )

    def has(self, field: z3.ArrayRef, values: Iterable[str]) -> z3.BoolRef:
        return z3.Or([z3.Select(field, text(value)) for value in values])

    def show(self, model: z3.ModelRef, request: Request) -> str:
        """The witness rule, restricted to the request and "*", and the request it grants."""
        fields = (
            ("apiGroups", self.groups, request.group),
            ("resources", self.resources, request.resource),
            ("verbs", self.verbs, request.verb),
        )
        shown = []
        for label, field, value in fields:
            candidates = {model.eval(value, model_completion=True).as_string(), "*"}
            held = sorted(
                c
                for c in candidates
                if z3.is_true(model.eval(z3.Select(field, text(c)), model_completion=True))
            )
            shown.append(f"{label} {held}")
        return f"rule {{{', '.join(shown)}}}, which grants {describe(model, request)}"

    def grants(self, request: Request) -> z3.BoolRef:
        return z3.And(
            z3.Or(z3.Select(self.groups, request.group), z3.Select(self.groups, text("*"))),
            z3.Or(
                z3.Select(self.resources, request.resource), z3.Select(self.resources, text("*"))
            ),
            z3.Or(z3.Select(self.verbs, request.verb), z3.Select(self.verbs, text("*"))),
        )


def escalation_policy_admits(
    rule: SymbolicRule, exempt: z3.BoolRef, tenant: z3.BoolRef
) -> z3.BoolRef:
    """restrict-rbac-escalation.yaml, one validation per conjunct."""
    escalating = z3.Or(
        rule.has(rule.verbs, ESCALATION_VERBS),
        z3.And(
            tenant,
            rule.has(rule.verbs, ("*",)),
            rule.has(rule.groups, ("", RBAC_GROUP, AUTH_GROUP, "*")),
            rule.has(rule.resources, (*ESCALATION_RESOURCES, "*")),
        ),
    )
    node_proxy = z3.And(
        rule.has(rule.groups, ("", "*")), rule.has(rule.resources, ("nodes/proxy", "nodes/*"))
    )
    secret_readers = z3.And(
        rule.has(rule.groups, ("", "*")),
        rule.has(rule.resources, ("secrets", "*")),
        rule.has(rule.verbs, ("list", "watch", "*")),
    )
    return z3.And(
        z3.Or(exempt, z3.Not(escalating)),
        z3.Or(exempt, z3.Not(node_proxy)),
        z3.Or(z3.Not(tenant), z3.Not(secret_readers)),
    )


def tenant_role(namespace: z3.ExprRef, name: z3.ExprRef) -> tuple[z3.BoolRef, z3.BoolRef]:
    """The exempt variable for a Role in a tenant namespace, which is never a system namespace."""
    cluster_scoped = namespace == text("")
    exempt = z3.Or(
        one_of(namespace, SYSTEM_NAMESPACES),
        z3.And(
            cluster_scoped,
            z3.Or(z3.PrefixOf(text("system:"), name), one_of(name, EXEMPT_ROLE_NAMES)),
        ),
    )
    in_tenant = z3.And(z3.Not(cluster_scoped), z3.Not(one_of(namespace, SYSTEM_NAMESPACES)))
    return exempt, in_tenant


def query_admitted_tenant_role(
    query: str, forbidden: Callable[[Request], z3.BoolRef], admits: Callable[..., z3.BoolRef]
) -> list[Finding]:
    rule = SymbolicRule.fresh(query)
    request = fresh_request(query)
    namespace, name = z3.String(f"{query}_namespace"), z3.String(f"{query}_name")
    exempt, tenant = tenant_role(namespace, name)
    model = solve(
        z3.And(tenant, admits(rule, exempt, tenant), rule.grants(request), forbidden(request))
    )
    if model is None:
        return []
    return [
        Finding(
            query,
            f"a Role in a tenant namespace passes the policies with {rule.show(model, request)}",
        )
    ]


def query_tenant_secret_readers(admits: Callable[..., z3.BoolRef]) -> list[Finding]:
    """Q2: no Role the policies admit in a tenant namespace lists or watches secrets."""

    def forbidden(request: Request) -> z3.BoolRef:
        return z3.And(
            request.group == text(""),
            request.resource == text("secrets"),
            one_of(request.verb, ("list", "watch")),
        )

    return query_admitted_tenant_role("tenant-secret-readers", forbidden, admits)


def query_tenant_escalation(admits: Callable[..., z3.BoolRef]) -> list[Finding]:
    """Q3: no Role the policies admit in a tenant namespace escalates, binds or impersonates."""

    def forbidden(request: Request) -> z3.BoolRef:
        return escalation_request(request)

    return query_admitted_tenant_role("tenant-escalation", forbidden, admits)


def run(extra: Iterable[Path]) -> list[Finding]:
    sources = rbac_sources([PLATFORM, CHART, *extra])
    findings = query_policy_pins()
    findings += query_aggregated_roles(sources)
    findings += query_static_cluster_admin(sources)
    findings += query_tenant_secret_readers(escalation_policy_admits)
    findings += query_tenant_escalation(escalation_policy_admits)
    return findings


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument(
        "--extra", type=Path, action="append", default=[], help="another directory of RBAC objects"
    )
    args = parser.parse_args(argv)
    findings = run(args.extra)
    for finding in findings:
        print(f"policy-smt: sat {finding.query}: {finding.detail}", file=sys.stderr)
    if findings:
        return 1
    print("policy-smt: every query is unsat")
    return 0


if __name__ == "__main__":
    sys.exit(main())
