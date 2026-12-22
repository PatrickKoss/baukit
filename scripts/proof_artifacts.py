"""Run the TLA+ models and the SMT checks of a scratch copy, with or without a mutant.

A model fails on a named invariant or property that TLC reports with the matching exit status. An
SMT check fails on a query that Z3 answers with a counterexample. A deadlock, a spec that does not
parse, a crash, a timeout and a changed policy pin are no verdict.
"""

from __future__ import annotations

import re
import shutil
import sys
from dataclasses import dataclass
from pathlib import Path

import proof_headers
from proof_headers import Artifact, Mutant
from proof_scratch import Outcome, Output, ScratchCopy, Verdict, execute
from step_count import environment_without_counts

MODEL_CHECK = "models/check.sh"
CONFIG_SUFFIX = ".cfg"
VIOLATION = re.compile(
    r"^FAIL  \S+ expected pass: .*?"
    r"(?P<violation>(?:Invariant|Action property|Temporal property) \S+ (?:is|was) violated)\b"
    r".*\(TLC exited (?:12|13)\)$",
    re.MULTILINE,
)
COUNTEREXAMPLE = re.compile(r"^\w+-smt: sat (?P<query>(?!policy-pin:)[^:]+):", re.MULTILINE)
EGRESS_POLICY = "rust/crates/baukit-egress/src/policy.rs"
EGRESS_TABLES = "fixtures/egress/generated-v1.json"
EXPORT_EGRESS_TABLES = [
    *("cargo", "test", "--locked", "--manifest-path", "rust/Cargo.toml"),
    *("-p", "baukit-egress", "--lib", "policy::export"),
]


@dataclass(frozen=True)
class ArtifactProof:
    """An SMT check, or one config of a model, with the mutants it has to catch."""

    path: str
    plan_id: str
    name: str
    mutants: tuple[Mutant, ...]
    guards: tuple[str, ...]

    @property
    def is_model(self) -> bool:
        return self.path.endswith(".tla")

    def is_touched(self, changed: set[str]) -> bool:
        """Whether a change can alter the verdict. A model reads only its directory."""
        directory = f"{Path(self.path).parent.as_posix()}/"
        files = {mutant.file for mutant in self.mutants}
        files |= {MODEL_CHECK} if self.is_model else {*self.guards, EGRESS_TABLES}
        return any(name in files or name.startswith(directory) for name in changed)


def split_by_config(found: Artifact) -> list[ArtifactProof]:
    path = Path(found.path)
    plan_id = found.plan_id or "-"
    if path.suffix != ".tla":
        return [ArtifactProof(found.path, plan_id, path.name, found.mutants, found.guards)]
    by_config: dict[str, list[Mutant]] = {}
    for mutant in found.mutants:
        by_config.setdefault(mutant.config or path.stem, []).append(mutant)
    return [
        ArtifactProof(
            found.path,
            plan_id,
            f"{path.parent.name}/{config}{CONFIG_SUFFIX}",
            tuple(mutants),
            found.guards,
        )
        for config, mutants in sorted(by_config.items())
    ]


def collect(root: Path) -> list[ArtifactProof]:
    return [
        proof for found in proof_headers.collect_artifacts(root) for proof in split_by_config(found)
    ]


class ArtifactRunner:
    def __init__(self, copy: ScratchCopy, work: Path, timeout: int, tla2tools: str):
        self.copy = copy
        self.timeout = timeout
        self.temporary = work / "tmp"
        self.environment = {
            **environment_without_counts(),
            "CARGO_TARGET_DIR": str(work / "build"),
            "PYTHONDONTWRITEBYTECODE": "1",
            "TLA2TOOLS_JAR": tla2tools,
            "TMPDIR": str(self.temporary),
        }

    def execute(self, command: list[str], **environment: str) -> Output:
        shutil.rmtree(self.temporary, ignore_errors=True)
        self.temporary.mkdir(parents=True)
        try:
            return execute(
                command, self.copy.path, {**self.environment, **environment}, self.timeout
            )
        finally:
            shutil.rmtree(self.temporary, ignore_errors=True)

    def prove(self, proof: ArtifactProof) -> Outcome:
        return self.model(proof) if proof.is_model else self.smt(proof)

    def model(self, proof: ArtifactProof) -> Outcome:
        output = self.execute(["sh", MODEL_CHECK, proof.name])
        if output.status == 0:
            return Outcome(Verdict.HOLDS)
        if found := VIOLATION.search(output.stdout):
            return Outcome(Verdict.FAILS, found["violation"])
        return output.error("TLC reported no violated property")

    def smt(self, proof: ArtifactProof) -> Outcome:
        output = self.execute([sys.executable, proof.path])
        if output.status == 0:
            return Outcome(Verdict.HOLDS)
        if found := COUNTEREXAMPLE.search(output.stderr):
            return Outcome(Verdict.FAILS, f"Z3 found a counterexample to {found['query']}")
        return output.error("Z3 found no counterexample")

    def baseline(self, proof: ArtifactProof) -> Outcome:
        self.copy.restore()
        return self.prove(proof)

    def mutated(self, proof: ArtifactProof, mutant: Mutant) -> Outcome:
        self.copy.restore()
        path = self.copy.path / mutant.file
        offsets = proof_headers.locate_in_artifact(mutant, path.read_text(encoding="utf-8"))
        if len(offsets) != 1:
            return Outcome(Verdict.ERROR, f"mutant text occurs {len(offsets)} times")
        self.copy.apply(path, mutant, offsets[0])
        if mutant.file == EGRESS_POLICY and (failure := self.export_egress_tables()):
            return failure
        return self.prove(proof)

    def export_egress_tables(self) -> Outcome | None:
        """The check reads the tables baukit-egress exports, not the Rust source."""
        tables = self.copy.path / EGRESS_TABLES
        before = tables.read_bytes()
        output = self.execute(EXPORT_EGRESS_TABLES, BAUKIT_UPDATE_FIXTURES="1")
        if output.status != 0:
            return output.error("the export of the egress tables failed")
        if tables.read_bytes() == before:
            return Outcome(Verdict.ERROR, "the mutant does not change the exported egress tables")
        return None
