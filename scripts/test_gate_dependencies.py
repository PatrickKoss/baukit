"""Every file a Rust build reads is a cache input of each step that builds it.

The gate cache trusts [quality.affected] in scripts/ci-gate.toml. This test finds build inputs
mechanically (include_str!/include_bytes!/include_dir! targets, the directories that cli/build.rs
embeds, and Cargo path dependencies),
maps each package to the steps that run its manifest, and fails when an input would not
invalidate one of those steps.
"""

import re
import tempfile
import tomllib
import unittest
from collections.abc import Iterable
from pathlib import Path, PurePosixPath

from process_runner import run_process
from test_gate_template import REPOSITORY, load_module

# The other alternatives consume comments and literals, so an include inside one is no match.
RUST_TOKEN = re.compile(
    r"""
    include_(?:str|bytes|dir)!\s*\(\s*"(?P<include>[^"]+)"
    | //[^\n]*
    | /\*.*?\*/
    | (?<!\w)[bc]?r(?P<hashes>\#*)".*?"(?P=hashes)
    | "(?:\\.|[^"\\])*"
    | '(?:\\(?:u\{[^}]*\}|x[0-9a-fA-F]{2}|.)|[^'\\])'
    """,
    re.S | re.X,
)
EMBEDDED_TABLE = re.compile(r"^const EMBEDDED_DIRS\b.*?^\];", re.M | re.S)
EMBEDDED_ENTRY = re.compile(r'\(\s*"\w+",\s*"([^"]+)",?\s*\)')
MANIFEST_FLAG = re.compile(r"--manifest-path\s+(\S*Cargo\.toml)")
STEP_FUNCTION = re.compile(r"^step_(\w+)\(\)\s*\{\n(.*?)^\}", re.M | re.S)
ONE_LINE_STEP = re.compile(r"^step_(\w+)\(\)\s*\{(.*)\}\s*$", re.M)

# Steps that build a manifest without naming it after --manifest-path in their own body.
INDIRECT_BUILDERS = {
    # `cd rust && cargo kani -p <crate>`, scripts/check-suite-features.sh, scripts/proof-mutants.py,
    # and the scripts/vector-generators.toml commands (also parsed, pinned here against a rewrite).
    "rust/Cargo.toml": {"kani", "proof-mutants", "suite-features", "vectors"},
    # These steps build the CLI binary through scripts they call, or `cargo run` it.
    "cli/Cargo.toml": {
        "baukit-check",
        "fixture-1",
        "fixture-2",
        "fixture-3",
        "affected-fixture",
        "native-android",
        "apk-bundle",
        "keycloak-browser",
    },
    # `python3 scripts/proof_kani.py --verus-equivalence` in step_verus_equivalence,
    # and scripts/proof-mutants.py.
    "rust/verus/equivalence/Cargo.toml": {"proof-mutants", "verus-equivalence"},
}

# Steps selected by fewer paths than their builds read. The release tier runs each of them and the
# result cache never answers for one, so a missing path delays its run and never hides a failure.
NARROW_STEPS = {
    "apk-bundle",  # Builds one app twice for minutes; its globs name what decides the bundle.
    "trace-suite-link",  # Builds whole products for minutes; its globs name the traced code.
    "trace-web",  # Builds whole products for minutes; its globs name the traced code.
    "trace-platform",  # Builds whole products for minutes; its globs name the traced code.
}

LINKED_TABLES = ("dependencies", "build-dependencies", "workspace.dependencies")

# Steps that compile a workspace without its test targets, so an input read only from a
# crate's tests/ directory cannot change their result.
LIBRARY_ONLY_STEPS = {
    "kani",  # `cargo kani -p <crate>` compiles the library with cfg(kani).
    "verus-equivalence",  # `cargo kani` on the equivalence crate compiles library harnesses.
    "vectors",  # Generators run examples and the one baukit-events test they name.
    "twin-diff",  # `cargo run -p baukit-twin-diff` builds its binary and the libraries.
    "examples-test",  # Builds examples/minimal-api against the libraries only.
}

# Steps that run only CLI commands which read none of the files the CLI embeds.
CLI_WITHOUT_EMBEDS_STEPS = {"model-traces"}

TRACE_TESTS = re.compile(r'^trace_tests="([^"]*)"', re.MULTILINE)
TYPESCRIPT_TRACE_CALL = re.compile(
    r"BAUKIT_TRACE_DIR=\$traces corepack pnpm\b.*?--filter @baukit/(\S+) exec((?:.*\\\n)*.*)"
)


def trace_test_pairs(script: str) -> list[tuple[str, str]]:
    listed = TRACE_TESTS.search(script)
    pairs = (pair.partition(":") for pair in (listed.group(1).split() if listed else []))
    return [(crate, target) for crate, _, target in pairs]


def typescript_trace_tests(script: str) -> set[str]:
    """The Vitest files that model-traces runs with BAUKIT_TRACE_DIR set."""
    calls = TYPESCRIPT_TRACE_CALL.findall(step_bodies(script)["model-traces"])
    return {
        f"typescript/packages/{package}/{path}"
        for package, arguments in calls
        for path in re.findall(r"src/\S+", arguments)
    }


def trace_test_packages(script: str) -> set[str]:
    """Crates whose tests/ targets model-traces builds. It names each paired target with --test, or
    --lib for a `crate:lib/filter` pair, so no other crate's tests/ files reach its build."""
    return {
        f"rust/crates/{crate}"
        for crate, target in trace_test_pairs(script)
        if not target.startswith("lib/")
    }


def trace_filter_matches(crate: Path, target: str) -> bool:
    """Whether the sources of a `target/filter` pair declare the module or test of the filter.
    nextest passes when one pair of many selects no test."""
    name, _, selected = target.partition("/")
    parts = [part for part in selected.split("::") if part]
    if not parts:
        return False
    modules = crate / "tests"
    if name == "lib":
        sources = list((crate / "src").rglob("*.rs"))
    elif (modules / name / "main.rs").is_file():
        modules = modules / name
        sources = [modules / "main.rs"]
    else:
        sources = [modules / f"{name}.rs"]
    for index, part in enumerate(parts):
        declared = re.compile(rf"\b(?:fn|mod) {re.escape(part)}\b")
        declaring = [
            source for source in sources if source.is_file() and declared.search(source.read_text())
        ]
        if not declaring:
            return False
        if index + 1 < len(parts) and name != "lib":
            sources, modules = module_files(declaring[0], modules, part)
    return True


def module_files(declared_in: Path, modules: Path, module: str) -> tuple[list[Path], Path]:
    """Where the source of `mod module;` can lie, and the folder of the modules inside it.

    A `#[path]` counts from the folder of the declaring file, and so do the modules inside:
    https://doc.rust-lang.org/reference/items/modules.html#the-path-attribute
    """
    pattern = rf'#\[path = "([^"]+)"\]\s*(?:pub(?:\([^)]*\))? )?mod {re.escape(module)};'
    if moved := re.search(pattern, declared_in.read_text()):
        file = declared_in.parent / moved[1]
        return [file], file.parent
    folder = modules / module
    return [modules / f"{module}.rs", folder / "mod.rs"], folder


# Inputs read outside the include macros.
EXTRA_INPUTS = {
    # cli/build.rs include_str!s every typescript/packages/*/package.json it lists at build
    # time and reruns on the pnpm lockfile.
    "cli": ["typescript/packages/*/package.json", "typescript/pnpm-lock.yaml"],
}


def tracked() -> list[str]:
    command = ["git", "-C", str(REPOSITORY), "ls-files"]
    return run_process(command, capture_output=True, text=True, check=True).stdout.splitlines()


def built_in_place(path: str) -> bool:
    # templates/ are rendered into products first; the CLI embeds them whole.
    return not path.startswith("templates/")


def normalize(path: PurePosixPath) -> str:
    parts: list[str] = []
    for part in path.parts:
        if part == "..":
            parts.pop()
        elif part != ".":
            parts.append(part)
    return "/".join(parts)


def lookup(data: dict, dotted: str) -> dict:
    for key in dotted.split("."):
        data = data.get(key, {})
    return data


def is_test_only(package: str, source: str) -> bool:
    return source.startswith(f"{package}/tests/")


class Packages:
    def __init__(self, files: list[str]):
        self.files = files
        self.manifests = sorted(
            path for path in files if path.endswith("Cargo.toml") and built_in_place(path)
        )
        self.directories = {
            str(PurePosixPath(manifest).parent): manifest for manifest in self.manifests
        }

    def owner(self, path: str) -> str | None:
        directory = PurePosixPath(path).parent
        while True:
            if str(directory) in self.directories:
                return str(directory)
            if str(directory) == ".":
                return None
            directory = directory.parent

    def workspace(self, package: str) -> str:
        manifest = self.directories[package]
        data = tomllib.loads((REPOSITORY / manifest).read_text())
        if "workspace" in data:
            return manifest
        parent = self.owner(str(PurePosixPath(package).parent / "Cargo.toml"))
        while parent is not None:
            root = tomllib.loads((REPOSITORY / self.directories[parent]).read_text())
            members = root.get("workspace", {}).get("members", [])
            if any(normalize(PurePosixPath(parent) / member) == package for member in members):
                return self.directories[parent]
            parent = self.owner(str(PurePosixPath(parent).parent / "Cargo.toml"))
        return manifest

    def path_dependencies(self, package: str, keys: tuple[str, ...]) -> set[str]:
        data = tomllib.loads((REPOSITORY / self.directories[package]).read_text())
        inherited = self.inherited_dependencies(package)
        found = set()
        for key in keys:
            for name, spec in lookup(data, key).items():
                if isinstance(spec, dict) and spec.get("workspace") is True:
                    found.update(inherited.get(name, set()))
                elif isinstance(spec, dict) and "path" in spec:
                    found.add(normalize(PurePosixPath(package) / spec["path"]))
        return found - {package}

    def inherited_dependencies(self, package: str) -> dict[str, set[str]]:
        root_manifest = self.workspace(package)
        if root_manifest == self.directories[package]:
            return {}
        root = str(PurePosixPath(root_manifest).parent)
        data = tomllib.loads((REPOSITORY / root_manifest).read_text())
        return {
            name: {normalize(PurePosixPath(root) / spec["path"])}
            for name, spec in lookup(data, "workspace.dependencies").items()
            if isinstance(spec, dict) and "path" in spec
        }

    def files_of(self, directory: str) -> list[str]:
        prefix = f"{directory}/"
        return [path for path in self.files if path.startswith(prefix)]


def step_bodies(script: str) -> dict[str, str]:
    bodies = {name: body for name, body in ONE_LINE_STEP.findall(script)}
    bodies.update(dict(STEP_FUNCTION.findall(script)))
    return {name.replace("_", "-"): body for name, body in bodies.items()}


def manifest_builders(script: str) -> dict[str, set[str]]:
    builders: dict[str, set[str]] = {}
    for step, body in step_bodies(script).items():
        for manifest in MANIFEST_FLAG.findall(body):
            builders.setdefault(manifest, set()).add(step)
    generators = tomllib.loads((REPOSITORY / "scripts/vector-generators.toml").read_text())
    for generator in generators["generator"] + generators.get("build", []):
        for manifest in MANIFEST_FLAG.findall(" ".join(generator["command"])):
            builders.setdefault(manifest, set()).add("vectors")
    for manifest, steps in INDIRECT_BUILDERS.items():
        builders.setdefault(manifest, set()).update(steps)
    return builders


def included_paths(source: str) -> list[str]:
    """The literals that the include macros of a Rust file name, without those in its strings."""
    return [token["include"] for token in RUST_TOKEN.finditer(source) if token["include"]]


def include_targets(packages: Packages, source: str) -> Iterable[str]:
    text = (REPOSITORY / source).read_text()
    package = packages.owner(source)
    for literal in included_paths(text):
        if "{" in literal:
            continue
        if literal.startswith("$CARGO_MANIFEST_DIR/"):
            target = PurePosixPath(package) / literal.removeprefix("$CARGO_MANIFEST_DIR/")
        else:
            target = PurePosixPath(source).parent / literal
        yield normalize(target)


def embedded_directories(build_script: str) -> list[str]:
    """The directories that a build script embeds through its EMBEDDED_DIRS table."""
    table = EMBEDDED_TABLE.search(build_script)
    return EMBEDDED_ENTRY.findall(table[0]) if table else []


def generator_source(generator: dict) -> str:
    """The file whose change must rerun a generator: the crate's lib.rs or the Python script."""
    command = generator["command"]
    if "package" in generator:
        return f"rust/crates/{generator['package']}/src/lib.rs"
    if "-p" in command:
        return f"rust/crates/{command[command.index('-p') + 1]}/src/lib.rs"
    if command[0] == "python3":
        return command[1]
    raise AssertionError(f"unknown vector generator command {command}")


class IncludedPathsTests(unittest.TestCase):
    def test_every_include_macro_counts(self):
        source = """
        const A: &str = include_str!("a.sql");
        const B: &[u8] = include_bytes!(
            "b.bin"
        );
        static C: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/c");
        fn quote<'a>(text: &'a str) -> bool { text.contains('"') || text.contains('\\'') }
        const D: &str = include_str!("d.sql"); // it's "half open
        const E: (&str, &str) = ("\\"", include_str!("e.sql"));
        """
        self.assertEqual(
            included_paths(source), ["a.sql", "b.bin", "$CARGO_MANIFEST_DIR/c", "d.sql", "e.sql"]
        )

    def test_an_include_inside_a_literal_or_comment_does_not_count(self):
        source = """
        const RAW: &str = r#"fn f() { query(include_str!("raw.sql")) }"#;
        const DEEP: &[u8] = br##"r#"x"# include_str!("deep.sql")"##;
        const PLAIN: &str = "include_str!(\\"plain.sql\\")";
        // include_str!("line.sql")
        /* include_str!("block.sql") */
        const REAL: &str = include_str!("real.sql");
        """
        self.assertEqual(included_paths(source), ["real.sql"])


class TraceFilterTests(unittest.TestCase):
    def test_a_filter_matches_modules_of_a_test_file_and_of_a_test_folder(self):
        with tempfile.TemporaryDirectory() as directory:
            crate = Path(directory)
            sources = {
                "tests/single.rs": 'mod trace;\n#[path = "support/moved.rs"]\nmod probe;',
                "tests/trace.rs": "mod inner;\nfn single_case() {}",
                "tests/trace/inner.rs": "fn inner_case() {}",
                "tests/support/moved.rs": "mod beside;",
                "tests/support/beside.rs": "fn moved_case() {}",
                "tests/folder/main.rs": "mod trace;",
                "tests/folder/trace.rs": "fn folder_case() {}",
            }
            for path, source in sources.items():
                (crate / path).parent.mkdir(parents=True, exist_ok=True)
                (crate / path).write_text(source)
            for target, matches in (
                ("single/trace", True),
                ("single/trace::single_case", True),
                ("single/trace::folder_case", False),
                ("single/trace::inner::inner_case", True),
                ("single/probe::beside::moved_case", True),
                ("single/probe::beside::other_case", False),
                ("folder/trace", True),
                ("folder/trace::folder_case", True),
                ("folder/trace::single_case", False),
                ("folder/renamed", False),
                ("missing/trace", False),
            ):
                with self.subTest(target=target):
                    self.assertEqual(trace_filter_matches(crate, target), matches)


class BuildInputTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        results = load_module("gate_results")
        gate = load_module("gate")
        listing = run_process(
            ["sh", str(REPOSITORY / "scripts/ci-gate.sh"), "--list-steps"],
            capture_output=True,
            text=True,
            check=True,
        ).stdout
        settings = gate.load_settings(REPOSITORY / "scripts/ci-gate.toml")
        cls.results = results
        cls.glob = staticmethod(gate.glob_pattern)
        cls.inputs = gate.input_map(settings)
        docs_only = [gate.glob_pattern(glob) for glob in gate.docs_only_paths(settings)]
        cls.docs_only = staticmethod(
            lambda path: any(pattern.fullmatch(path) for pattern in docs_only)
        )
        cls.specs = {
            step.name: results.StepSpec(step.name, step.mode, step.tokens)
            for step in gate.parse_steps(listing)
        }
        cls.packages = Packages(tracked())
        script = (REPOSITORY / "scripts/ci-gate.sh").read_text()
        cls.builders = {
            manifest: (steps & cls.specs.keys()) - NARROW_STEPS
            for manifest, steps in manifest_builders(script).items()
        }
        cls.trace_packages = trace_test_packages(script)
        cls.trace_pairs = trace_test_pairs(script)

    def test_a_narrow_step_runs_in_every_release_and_never_from_the_cache(self):
        quality = tomllib.loads((REPOSITORY / "scripts/ci-gate.toml").read_text())["quality"]
        self.assertLessEqual(NARROW_STEPS, set(quality["tiers"]["release_only"]))
        self.assertLessEqual(NARROW_STEPS, set(quality["cache"]["never"]))

    def steps_seeing(self, path: str) -> set[str]:
        classes = self.results.classify([path], self.inputs)
        return {
            name for name, spec in self.specs.items() if self.results.step_inputs(spec, classes)
        }

    def package_builders(self) -> dict[str, set[str]]:
        """Steps that compile each package, following path dependencies to their dependents.

        A dev-dependency is compiled only by the dependent's own steps, so only normal and
        build edges pass a dependent's builders on transitively.
        """
        packages = self.packages
        direct = {
            package: set(self.builders.get(packages.workspace(package), set()))
            for package in packages.directories
        }
        linked: dict[str, set[str]] = {package: set() for package in packages.directories}
        tested: dict[str, set[str]] = {package: set() for package in packages.directories}
        for package in packages.directories:
            for dependency in packages.path_dependencies(package, LINKED_TABLES):
                linked.setdefault(dependency, set()).add(package)
            for dependency in packages.path_dependencies(package, ("dev-dependencies",)):
                tested.setdefault(dependency, set()).add(package)
        resolved: dict[str, set[str]] = {}

        def resolve(package: str, seen: frozenset[str]) -> set[str]:
            if package in resolved:
                return resolved[package]
            steps = set(direct.get(package, set()))
            for dependent in tested.get(package, set()):
                steps |= direct.get(dependent, set())
            for dependent in linked.get(package, set()) - seen:
                steps |= resolve(dependent, seen | {package})
            resolved[package] = steps
            return steps

        return {package: resolve(package, frozenset()) for package in packages.directories}

    def own_builders(self, package: str) -> set[str]:
        """Steps that compile the package's own test targets: those of its workspace."""
        steps = self.builders.get(self.packages.workspace(package), set()) - LIBRARY_ONLY_STEPS
        return steps if package in self.trace_packages else steps - {"model-traces"}

    def package_inputs(self, package: str) -> dict[str, bool]:
        """Each file the package's build reads, mapped to whether only its tests read it.

        Every file under the package directory counts, except the docs_only markdown no build
        reads; a docs_only file an include macro names still counts.
        """
        files = self.packages.files_of(package) if package != "rust" else ["rust/Cargo.toml"]
        inputs = {path: is_test_only(package, path) for path in files if not self.docs_only(path)}
        for source in files:
            if not source.endswith(".rs"):
                continue
            for target in include_targets(self.packages, source):
                for path in self.packages.files_of(target) or [target]:
                    inputs[path] = inputs.get(path, True) and is_test_only(package, source)
        build_script = REPOSITORY / package / "build.rs"
        if build_script.is_file():
            for directory in embedded_directories(build_script.read_text()):
                inputs.update({path: False for path in self.packages.files_of(directory)})
        for pattern in EXTRA_INPUTS.get(package, []):
            regex = self.glob(pattern)
            inputs.update({path: False for path in self.packages.files if regex.fullmatch(path)})
        return inputs

    def test_embedded_directories_hold_tracked_files(self):
        directories = embedded_directories((REPOSITORY / "cli/build.rs").read_text())
        self.assertIn("templates/common", directories)
        self.assertIn("deploy/platform/lint/ci-policies/bundle", directories)
        for directory in directories:
            with self.subTest(directory=directory):
                self.assertTrue(self.packages.files_of(directory))

    def test_include_targets_exist(self):
        sources = (path for path in self.packages.files if path.endswith(".rs"))
        for source in filter(built_in_place, sources):
            for target in include_targets(self.packages, source):
                with self.subTest(source=source, target=target):
                    exists = (REPOSITORY / target).exists()
                    self.assertTrue(exists, f"{source} includes {target}, which does not exist")

    def test_every_trace_filter_selects_a_test(self):
        filtered = [(crate, target) for crate, target in self.trace_pairs if "/" in target]
        self.assertTrue(filtered)
        for crate, target in filtered:
            with self.subTest(pair=f"{crate}:{target}"):
                directory = REPOSITORY / "rust/crates" / crate
                self.assertTrue(
                    trace_filter_matches(directory, target), "the filter names no test or module"
                )

    def test_every_typescript_test_that_writes_traces_runs_in_model_traces(self):
        script = (REPOSITORY / "scripts/ci-gate.sh").read_text()
        writers = {
            path
            for path in self.packages.files
            if path.startswith("typescript/packages/")
            and path.endswith(".test.ts")
            and not path.startswith("typescript/packages/trace-validation/")
            and "traceSinkFromEnv(" in (REPOSITORY / path).read_text()
        }
        self.assertTrue(writers)
        self.assertEqual(typescript_trace_tests(script), writers)

    def test_every_build_input_invalidates_its_builders(self):
        gaps = []
        for package, steps in sorted(self.package_builders().items()):
            if not steps:
                continue
            for path, tests_only in sorted(self.package_inputs(package).items()):
                needed = self.own_builders(package) if tests_only else steps
                if package == "cli" and not path.startswith("cli/"):
                    needed = needed - CLI_WITHOUT_EMBEDS_STEPS
                missing = needed - self.steps_seeing(path)
                if missing:
                    gaps.append(f"{path} (read by {package}) misses {sorted(missing)}")
        self.assertEqual(gaps, [], "\n".join(gaps[:40]))

    def test_vectors_reruns_for_its_generators_and_full_gates_for_its_outputs(self):
        generators = tomllib.loads((REPOSITORY / "scripts/vector-generators.toml").read_text())
        for generator in generators["generator"]:
            sources = (
                generator_source(generator),
                "scripts/regenerate-vectors.py",
                "scripts/vector-generators.toml",
            )
            for source in sources:
                with self.subTest(generator=generator["output"], source=source):
                    self.assertIn("vectors", self.steps_seeing(source))
            classes = self.results.classify([generator["output"]], self.inputs)
            self.assertIsNone(classes[generator["output"]], "outputs are shared")

    def test_known_edges_are_found(self):
        builders = self.package_builders()
        self.assertIn("verus-equivalence", builders["rust/crates/baukit-sync"])
        self.assertIn("vectors", builders["rust/crates/baukit-core"])
        self.assertIn("examples-test", builders["rust/crates/baukit-http"])
        self.assertIn("lint/agent-rules.md", self.package_inputs("cli"))
        self.assertIn("deploy/observability/lint/check-metric-names.py", self.package_inputs("cli"))
        self.assertIn("model-traces", self.own_builders("rust/crates/baukit-erasure"))
        self.assertNotIn("model-traces", self.own_builders("rust/crates/baukit-audit"))


if __name__ == "__main__":
    unittest.main()
