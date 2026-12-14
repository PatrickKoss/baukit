#!/usr/bin/env python3
"""Fail when a product can open more connections than its tenant database admits.

    helm template shop oci://... -f values.yaml > shop.yaml
    kustomize build deploy/postgres > database.yaml
    connection_budget.py --app shop.yaml --database database.yaml --pooler pooler.yaml

--app takes the rendered baukit-app chart with backing.postgres.mode: shared, --database the built
components/tenant-database. --from-app takes the release that the rollout replaces, for example the
one before a change of the login, the pool or the replicas. A setting that only a Secret or a file
in the image holds is invisible here, so pass --api-listens when the API sets database.listen_url.
The seed Job does not count, because the chart renders it only for a local environment.
"""

from __future__ import annotations

import argparse
import math
import sys
from dataclasses import dataclass
from pathlib import Path

import yaml

DEFAULT_POOL = 10
DEFAULT_WORKER_CONCURRENCY = 4
LISTENER = 1
MIGRATION = 1
MAINTENANCE = 1
POOL = "__DATABASE__MAX_CONNECTIONS"
METHOD = "__DATABASE__CREDENTIALS__METHOD"
CONCURRENCY = "__WORKER__CONCURRENCY"
CERTIFICATE = "client_certificate"
POOLER_PEER = "cnpg.io/poolerName"


class BudgetError(Exception):
    pass


@dataclass(frozen=True)
class Process:
    """One process of a release with the direct connections that each of its pods opens."""

    replicas: int
    surge: int
    direct: int
    certificate: bool


@dataclass(frozen=True)
class Release:
    api: Process
    worker: Process | None
    migration: Process | None
    maintenance: Process | None
    worker_pool: int
    worker_concurrency: int


@dataclass(frozen=True)
class Limits:
    database: int
    password_logins: dict[str, int]
    certificate_logins: dict[str, int]
    pooled: int


@dataclass(frozen=True)
class Demand:
    pooled: int
    api: int
    worker: int
    migration: int
    maintenance: int
    certificate: int

    @property
    def total(self) -> int:
        return self.pooled + self.api + self.worker + self.migration + self.maintenance

    @property
    def password(self) -> int:
        return self.total - self.certificate


def of_kind(docs: list[dict], kind: str) -> list[dict]:
    return [doc for doc in docs if doc.get("kind") == kind]


def for_process(docs: list[dict], kind: str, process: str) -> dict | None:
    found = [
        doc
        for doc in of_kind(docs, kind)
        if doc["metadata"].get("labels", {}).get("baukit.dev/process") == process
    ]
    if len(found) > 1:
        raise BudgetError(f"more than one {kind} of process {process}; render one release")
    return found[0] if found else None


def setting(workload: dict, suffix: str) -> str | None:
    env = workload["spec"]["template"]["spec"]["containers"][0].get("env", [])
    values = [entry.get("value") for entry in env if entry["name"].endswith(suffix)]
    return values[-1] if values else None


def uses_pooler(docs: list[dict], process: str) -> bool:
    policies = [
        policy
        for policy in of_kind(docs, "NetworkPolicy")
        if policy["metadata"]["name"].endswith(f"-{process}-backing-egress")
    ]
    if len(policies) != 1:
        raise BudgetError(
            f"no backing-egress NetworkPolicy of {process}; render backing.postgres.mode: shared"
            " with networkPolicy.enabled: true"
        )
    peers = [peer for rule in policies[0]["spec"]["egress"] for peer in rule["to"]]
    return any(POOLER_PEER in peer.get("podSelector", {}).get("matchLabels", {}) for peer in peers)


def pod_count(docs: list[dict], deployment: dict) -> int:
    name = deployment["metadata"]["name"]
    for scaler in of_kind(docs, "HorizontalPodAutoscaler"):
        if scaler["spec"]["scaleTargetRef"]["name"] == name:
            return int(scaler["spec"]["maxReplicas"])
    return int(deployment["spec"].get("replicas", 1))


def surge(deployment: dict, replicas: int) -> int:
    strategy = deployment["spec"].get("strategy", {})
    if strategy.get("type") == "Recreate":
        return 0
    value = strategy.get("rollingUpdate", {}).get("maxSurge", "25%")
    if isinstance(value, str) and value.endswith("%"):
        return math.ceil(replicas * int(value.removesuffix("%")) / 100)
    return int(value)


def direct_process(docs: list[dict], deployment: dict, direct: int) -> Process:
    replicas = pod_count(docs, deployment)
    extra = surge(deployment, replicas)
    canaries = [c["spec"]["targetRef"]["name"] for c in of_kind(docs, "Canary")]
    if deployment["metadata"]["name"] in canaries:
        replicas *= 2
    return Process(replicas, extra, direct, setting(deployment, METHOD) == CERTIFICATE)


def direct_job(docs: list[dict], process: str, job: dict | None, direct: int) -> Process | None:
    if job is None or uses_pooler(docs, process):
        return None
    return Process(1, 0, direct, setting(job, METHOD) == CERTIFICATE)


def release(docs: list[dict], api_listens: bool) -> Release:
    api = for_process(docs, "Deployment", "api")
    if api is None:
        raise BudgetError("no API Deployment; pass the rendered baukit-app chart")
    if not uses_pooler(docs, "api"):
        raise BudgetError("the API does not use the pooler")
    worker = for_process(docs, "Deployment", "worker")
    pool = concurrency = 0
    worker_process = None
    if worker is not None:
        pool = int(setting(worker, POOL) or DEFAULT_POOL)
        concurrency = int(setting(worker, CONCURRENCY) or DEFAULT_WORKER_CONCURRENCY)
        if not uses_pooler(docs, "worker"):
            worker_process = direct_process(docs, worker, pool + LISTENER)
    cron_job = for_process(docs, "CronJob", "maintenance")
    return Release(
        api=direct_process(docs, api, LISTENER if api_listens else 0),
        worker=worker_process,
        migration=direct_job(docs, "migrate", for_process(docs, "Job", "migrate"), MIGRATION),
        maintenance=direct_job(
            docs, "maintenance", cron_job and cron_job["spec"]["jobTemplate"], MAINTENANCE
        ),
        worker_pool=pool,
        worker_concurrency=concurrency,
    )


def most_pods(old: Process | None, new: Process | None) -> tuple[int, int]:
    """Old and new pods at the moment of a rollout with the most connections."""
    if old is None or new is None:
        return (old.replicas if old else 0), (new.replicas if new else 0)
    total = max(old.replicas, new.replicas) + new.surge
    splits = [(stale, min(new.replicas, total - stale)) for stale in range(old.replicas + 1)]
    return max(splits, key=lambda split: split[0] * old.direct + split[1] * new.direct)


def demand(old: Release, new: Release, pooled: int) -> Demand:
    certificate = 0
    sums = []
    for before, after in ((old.api, new.api), (old.worker, new.worker)):
        stale, fresh = most_pods(before, after)
        parts = [(stale, before), (fresh, after)]
        sums.append(sum(pods * process.direct for pods, process in parts if process))
        certificate += sum(
            pods * process.direct for pods, process in parts if process and process.certificate
        )
    migration = new.migration
    maintenance = new.maintenance or old.maintenance
    certificate += sum(job.direct for job in (migration, maintenance) if job and job.certificate)
    return Demand(
        pooled=pooled,
        api=sums[0],
        worker=sums[1],
        migration=migration.direct if migration else 0,
        maintenance=maintenance.direct if maintenance else 0,
        certificate=certificate,
    )


def limits(database_docs: list[dict], pooler_docs: list[dict]) -> Limits:
    databases = of_kind(database_docs, "Database")
    if len(databases) != 1:
        raise BudgetError(f"expected one Database, found {len(databases)}")
    [pooler] = of_kind(pooler_docs, "Pooler")
    logins = [r["spec"] for r in of_kind(database_docs, "DatabaseRole") if r["spec"].get("login")]
    instances = int(pooler["spec"].get("instances", 1))
    return Limits(
        database=int(databases[0]["spec"]["connectionLimit"]),
        password_logins={
            r["name"]: int(r["connectionLimit"]) for r in logins if not r.get("disablePassword")
        },
        certificate_logins={
            r["name"]: int(r["connectionLimit"]) for r in logins if r.get("disablePassword")
        },
        pooled=instances * int(pooler["spec"]["pgbouncer"]["parameters"]["max_db_connections"]),
    )


def findings(old: Release, new: Release, limit: Limits) -> list[str]:
    need = demand(old, new, limit.pooled)
    found = []
    if need.total > limit.database:
        found.append(
            f"the database admits {limit.database} connections, the product can open {need.total}:"
            f" {need.pooled} through the pooler, {need.worker} from workers, {need.api} from API"
            f" listeners, {need.migration} from the migration Job, {need.maintenance} from the"
            " maintenance job"
        )
    for name, admitted in limit.password_logins.items():
        if need.password > admitted:
            found.append(f"login {name} admits {admitted} connections, {need.password} can use it")
    if need.certificate and not limit.certificate_logins:
        found.append("a process uses a client certificate, but the database has no such login")
    for name, admitted in limit.certificate_logins.items():
        if need.certificate > admitted:
            found.append(
                f"login {name} admits {admitted} connections, {need.certificate} can use it"
            )
    if new.worker is not None and new.worker_concurrency >= new.worker_pool:
        found.append(
            f"worker.concurrency {new.worker_concurrency} leaves the runner no connection of a"
            f" pool of {new.worker_pool} when every job holds one"
        )
    return found


def load(path: Path) -> list[dict]:
    return [doc for doc in yaml.safe_load_all(path.read_text()) if isinstance(doc, dict)]


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--app", type=Path, required=True)
    parser.add_argument("--from-app", type=Path, help="the release that the rollout replaces")
    parser.add_argument("--database", type=Path, required=True)
    parser.add_argument("--pooler", type=Path, required=True)
    parser.add_argument("--api-listens", action="store_true")
    args = parser.parse_args()
    try:
        new = release(load(args.app), args.api_listens)
        old = release(load(args.from_app), args.api_listens) if args.from_app else new
        limit = limits(load(args.database), load(args.pooler))
    except BudgetError as error:
        print(f"connection budget: {error}", file=sys.stderr)
        return 2
    found = findings(old, new, limit)
    for finding in found:
        print(f"connection budget: {finding}", file=sys.stderr)
    need = demand(old, new, limit.pooled)
    print(
        f"connection budget: {need.total} of {limit.database} (pooler {need.pooled}, worker"
        f" {need.worker}, API listeners {need.api}, migration {need.migration},"
        f" maintenance {need.maintenance})"
    )
    return 1 if found else 0


if __name__ == "__main__":
    raise SystemExit(main())
