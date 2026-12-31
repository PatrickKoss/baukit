import fcntl
import json
import os
import re
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from collections.abc import Callable
from pathlib import Path

from process_runner import run_process, start_process

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts/trace-e2e.sh"
JOBS = Path("crates/baukit-jobs/src")
PLAN = Path("crates/baukit-suite/src/platform/plan_organization.rs")
LINK = Path("crates/baukit-suite/src/services/link.rs")
SUITE_STORE = Path("crates/baukit-suite/src/adapters/postgres/requests.rs")
SESSION = Path("crates/baukit-auth/src/browser_session/service/rotation.rs")
JOBS_FILES = (JOBS / "store.rs", JOBS / "store/lease.rs")
KERNEL = Path("crates/baukit-erasure/src/kernel.rs")
SCOPED_WRITES = Path("crates/baukit-erasure/src/postgres/scoped.rs")
RUNNER = JOBS / "runner/attempt.rs"


def scrubbed_env() -> dict[str, str]:
    return {
        key: value
        for key, value in os.environ.items()
        if not key.startswith(("BAUKIT_", "PRUEFSTAND_", "TRACE_E2E_", "E2E_"))
    }


def run(*args: str, env: dict[str, str] | None = None) -> tuple[int, str]:
    result = run_process(
        ["bash", str(SCRIPT), *args],
        capture_output=True,
        text=True,
        env=scrubbed_env() if env is None else env,
        timeout=60,
    )
    return result.returncode, result.stdout + result.stderr


FAKE_CARGO = """#!/usr/bin/env bash
printf 'cargo wrapper=%s %s\\n' "${RUSTC_WRAPPER-unset}" "$*" >>"$FAKE_LOG"
[ "$1" = build ] && [ -n "${FAKE_BUILD_FAILS:-}" ] && exit 1
if [ "$1" = build ]; then
  mkdir -p "$TRACE_E2E_CLI_TARGET/debug"
  printf '#!/bin/sh\\necho "baukit $*" >>"$FAKE_LOG"\\n' >"$TRACE_E2E_CLI_TARGET/debug/baukit"
  chmod +x "$TRACE_E2E_CLI_TARGET/debug/baukit"
fi
"""
FAKE_COREPACK = """#!/bin/sh
echo "corepack $*" >>"$FAKE_LOG"
"""
COMPOSE_CONFIG = (
    '{"services":{"trace-api":{"network_mode":"service:trace-net",'
    '"environment":{"TVG__HTTP__PORT":"8000","TVG__OPS__PORT":"9000"}},'
    '"trace-net":{"ports":[{"target":8000,"published":"8180"},{"target":9000,"published":"9190"}]},'
    '"keycloak":{"ports":[{"target":8080,"published":"8181"}]}}}'
)
ANSWER_CONFIG = f"""case "$*" in *" config --format json"*) echo '{COMPOSE_CONFIG}' ;; esac
"""
FAKE_DOCKER = (
    """#!/bin/sh
echo "docker $*" >>"$FAKE_LOG"
"""
    + ANSWER_CONFIG
    + """
case " $* " in *" build "*) exit 1 ;; esac
"""
)


TRACED = ("trace-migrate", "trace-api", "trace-worker-1", "trace-worker-2")


def write_compose(fixture: Path, services: tuple[str, ...] = TRACED) -> None:
    lines = ["services:", "  postgres:", "    image: postgres"]
    for service in services:
        lines += [f"  {service}:", "    build: ."]
    (fixture / "compose.yaml").write_text("\n".join([*lines, "volumes: {}", ""]))


class FakeTools:
    def __init__(self, test: unittest.TestCase) -> None:
        self.root = Path(tempfile.mkdtemp())
        test.addCleanup(shutil.rmtree, self.root)
        self.bin = self.root / "bin"
        self.bin.mkdir()
        self.log = self.root / "calls.log"
        self.cli_target = self.root / "cli-target"
        for name, body in (
            ("cargo", FAKE_CARGO),
            ("corepack", FAKE_COREPACK),
            ("docker", FAKE_DOCKER),
        ):
            tool = self.bin / name
            tool.write_text(body)
            tool.chmod(0o755)

    def replace(self, name: str, body: str) -> None:
        tool = self.bin / name
        tool.write_text(body)
        tool.chmod(0o755)

    def env(self, **extra: str) -> dict[str, str]:
        env = scrubbed_env()
        env.pop("CARGO_BUILD_JOBS", None)
        env.update(
            PATH=f"{self.bin}:{env['PATH']}",
            FAKE_LOG=str(self.log),
            XDG_CACHE_HOME=str(self.root / "cache"),
            TRACE_E2E_CLI_TARGET=str(self.cli_target),
            RUSTC_WRAPPER="kache",
            **extra,
        )
        return env

    def calls(self) -> list[str]:
        return self.log.read_text().splitlines() if self.log.exists() else []


class TraceE2eRevertTest(unittest.TestCase):
    def setUp(self) -> None:
        self.rust = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.rust)
        for relative in (
            *JOBS_FILES,
            RUNNER,
            SESSION,
            PLAN,
            LINK,
            SUITE_STORE,
            KERNEL,
            SCOPED_WRITES,
        ):
            target = self.rust / relative
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(ROOT / "rust" / relative, target)

    def test_joblease_revert_drops_every_claim_predicate(self) -> None:
        code, output = run("revert", "joblease-attempt", str(self.rust))
        self.assertEqual(code, 0, output)
        for relative in JOBS_FILES:
            original = (ROOT / "rust" / relative).read_text()
            reverted = (self.rust / relative).read_text()
            self.assertIn("claims = $", original)
            self.assertNotIn("claims = $", reverted)
        deadline = "timeout_at(expires_at, renewal)"
        self.assertIn(deadline, (ROOT / "rust" / RUNNER).read_text())
        self.assertNotIn(deadline, (self.rust / RUNNER).read_text())
        self.assertEqual((self.rust / SESSION).read_text(), (ROOT / "rust" / SESSION).read_text())

    def test_bff_revert_awaits_the_refresh_inline(self) -> None:
        code, output = run("revert", "bff-inline-refresh", str(self.rust))
        self.assertEqual(code, 0, output)
        reverted = (self.rust / SESSION).read_text()
        self.assertIn(
            "tokio::spawn(refresh.instrument(Span::none()));",
            (ROOT / "rust" / SESSION).read_text(),
        )
        self.assertNotIn("tokio::spawn(refresh", reverted)
        self.assertIn("refresh.instrument(Span::none()).await;", reverted)

    def test_membership_revert_ignores_the_eviction_epoch(self) -> None:
        check = "if members.epoch(&key) != started {"
        self.assertIn(check, (ROOT / "rust" / PLAN).read_text())
        code, output = run("revert", "membership-no-epoch", str(self.rust))
        self.assertEqual(code, 0, output)
        reverted = (self.rust / PLAN).read_text()
        self.assertNotIn(check, reverted)
        self.assertIn("if false && members.epoch(&key) != started {", reverted)

    def test_suite_link_revert_prepares_a_new_link_for_every_complete(self) -> None:
        stored = "if let Some(exchange) = &request.exchange {"
        guard = "AND consumed_at IS NULL AND initiator_link_id IS NULL"
        self.assertIn(stored, (ROOT / "rust" / LINK).read_text())
        self.assertIn(guard, (ROOT / "rust" / SUITE_STORE).read_text())
        code, output = run("revert", "suitelink-fresh-prepare", str(self.rust))
        self.assertEqual(code, 0, output)
        self.assertNotIn(stored, (self.rust / LINK).read_text())
        self.assertNotIn(guard, (self.rust / SUITE_STORE).read_text())

    def test_erasure_reverts_trust_a_bare_404_and_drop_the_subject_lock_of_a_request(self) -> None:
        for revert, source, fixed in (
            ("erasure-any-not-found", KERNEL, "if status == NOT_FOUND && body_says_missing {\n"),
            ("erasure-lock-free-guard", SCOPED_WRITES, "advisory_xact_lock"),
        ):
            with self.subTest(revert=revert):
                code, output = run("revert", revert, str(self.rust))
                self.assertEqual(code, 0, output)
                original = (ROOT / "rust" / source).read_text()
                self.assertLess(
                    (self.rust / source).read_text().count(fixed), original.count(fixed)
                )

    def test_a_revert_fails_when_one_of_its_places_moved(self) -> None:
        for revert, place in (
            ("joblease-attempt", JOBS_FILES[1]),
            ("suitelink-fresh-prepare", SUITE_STORE),
        ):
            with self.subTest(revert=revert):
                (self.rust / place).write_text("fn moved() {}\n")
                code, output = run("revert", revert, str(self.rust))
                self.assertEqual(code, 2, output)
                self.assertIn("did not apply", output)

    def test_revert_fails_when_the_fixed_code_moved(self) -> None:
        (self.rust / SESSION).write_text("fn refresh() {}\n")
        code, output = run("revert", "bff-inline-refresh", str(self.rust))
        self.assertEqual(code, 2)
        self.assertIn("did not apply", output)

    def test_unknown_revert_is_a_usage_error(self) -> None:
        code, output = run("revert", "nothing", str(self.rust))
        self.assertEqual(code, 2)
        self.assertIn("unknown revert nothing", output)


class TraceE2eFixtureTest(unittest.TestCase):
    def setUp(self) -> None:
        self.tools = FakeTools(self)
        self.parent = self.tools.root / "fixtures"

    def test_fixture_builds_the_cli_without_a_wrapper_or_a_clean(self) -> None:
        code, output = run(
            "fixture", str(self.parent), "tvx", env=self.tools.env(BAUKIT_TYPESCRIPT_BUILT="1")
        )
        self.assertEqual(code, 0, output)
        manifest = ROOT / "cli/Cargo.toml"
        target = f"--target-dir {self.tools.cli_target}"
        web = self.parent / "tvx/web"
        self.assertEqual(
            self.tools.calls(),
            [
                f"cargo wrapper= build --manifest-path {manifest} --bin baukit {target}",
                f"baukit new tvx --backend --worker --web --auth oidc --dir {self.parent} "
                f"--baukit-path {ROOT / 'rust'}",
                f"corepack pnpm --dir {web} install --frozen-lockfile",
                f"corepack pnpm --dir {web} build",
                f"corepack pnpm --dir {web} exec playwright install chromium",
            ],
        )

    def test_a_port_offset_reaches_every_generated_product(self) -> None:
        env = self.tools.env(BAUKIT_TYPESCRIPT_BUILT="1", TRACE_E2E_PORT_OFFSET="1500")
        for command in ("fixture", "platform-fixture", "backend-fixture"):
            code, output = run(command, str(self.parent), f"tvx-{command}", env=env)
            self.assertEqual(code, 0, output)
        products = [call for call in self.tools.calls() if call.startswith("baukit new ")]
        self.assertEqual(len(products), 3, products)
        for call in products:
            self.assertIn(" --port-offset 1500 ", call)

    def test_fixture_leaves_the_shared_cli_build_alone(self) -> None:
        env = self.tools.env(BAUKIT_TYPESCRIPT_BUILT="1", FAKE_BUILD_FAILS="1")
        del env["TRACE_E2E_CLI_TARGET"]
        run("fixture", str(self.parent), "tvx", env=env)
        self.assertEqual(
            self.tools.calls()[0].rpartition(" ")[2], str(ROOT / "cli/target/trace-e2e")
        )

    def test_fixture_reuses_prebuilt_baukit_cli_when_executable(self) -> None:
        prebuilt = self.tools.root / "prebuilt-baukit"
        prebuilt.write_text('#!/bin/sh\necho "prebuilt-baukit $*" >>"$FAKE_LOG"\n')
        prebuilt.chmod(0o755)
        code, output = run(
            "backend-fixture",
            str(self.parent),
            "tvx",
            env=self.tools.env(BAUKIT_CLI=str(prebuilt)),
        )
        self.assertEqual(code, 0, output)
        self.assertEqual(
            self.tools.calls(),
            [
                f"prebuilt-baukit new tvx --backend --worker --dir {self.parent} "
                f"--baukit-path {ROOT / 'rust'}",
            ],
        )

    def test_fixture_builds_cli_when_baukit_cli_is_not_executable(self) -> None:
        missing = self.tools.root / "missing-baukit"
        code, output = run(
            "backend-fixture",
            str(self.parent),
            "tvx",
            env=self.tools.env(BAUKIT_CLI=str(missing)),
        )
        self.assertEqual(code, 0, output)
        calls = self.tools.calls()
        self.assertEqual(len(calls), 2, calls)
        self.assertTrue(calls[0].startswith("cargo wrapper= build"), calls)

    def test_fixture_stops_when_the_build_fails(self) -> None:
        env = self.tools.env(BAUKIT_TYPESCRIPT_BUILT="1", FAKE_BUILD_FAILS="1")
        code, output = run("fixture", str(self.parent), "tvx", env=env)
        self.assertNotEqual(code, 0, output)
        calls = self.tools.calls()
        self.assertEqual(len(calls), 1, calls)
        self.assertIn("build --manifest-path", calls[0])
        self.assertFalse((self.tools.cli_target / "debug/baukit").exists())


class TraceE2eImageCacheTest(unittest.TestCase):
    def setUp(self) -> None:
        self.tools = FakeTools(self)
        self.fixture = self.tools.root / "tvx"
        self.fixture.mkdir()
        write_compose(self.fixture)

    def override_values(self, key: str, scenario: str, *revert: str) -> set[str]:
        out = self.tools.root / f"out-{'-'.join(revert) or 'fixed'}"
        env = self.tools.env()
        code, output = run("run", str(self.fixture), str(out), scenario, *revert, env=env)
        self.assertEqual(code, 2, output)
        lines = (line.strip() for line in (out / "compose.override.yaml").read_text().splitlines())
        return {line.split(":", 1)[1].strip() for line in lines if line.startswith(f"{key}:")}

    def test_variants_share_the_cache_and_build_baukit_from_their_own_paths(self) -> None:
        backend = self.fixture / "backend"
        backend.mkdir()
        manifest = f'baukit-jobs = {{ path = "{ROOT}/rust/crates/baukit-jobs" }}\n'
        (backend / "Cargo.toml").write_text(manifest)
        for revert, context in (
            ((), "backend"),
            (("joblease-attempt",), "backend-joblease-attempt"),
        ):
            with self.subTest(revert=revert):
                self.assertEqual(
                    self.override_values("CARGO_TARGET_CACHE_PREFIX", "f05", *revert),
                    {"trace-e2e-tvx"},
                )
                self.assertEqual(self.override_values("BACKEND_CONTEXT", "f05", *revert), {context})
        self.assertEqual((backend / "Cargo.toml").read_text(), manifest)
        reverted = (self.fixture / "backend-joblease-attempt/Cargo.toml").read_text()
        self.assertIn(f"{ROOT}/rust-joblease-attempt/crates/baukit-jobs", reverted)
        self.assertEqual(
            self.override_values("BAUKIT_DESTINATION", "f05", "joblease-attempt"),
            {f"{ROOT}/rust-joblease-attempt"},
        )


class TraceE2eProjectTest(unittest.TestCase):
    def test_two_products_of_one_name_get_two_compose_projects(self) -> None:
        tools = FakeTools(self)
        tools.replace(
            "docker", FAKE_DOCKER + 'echo "$COMPOSE_PROJECT_NAME" >>"$FAKE_LOG.project"\n'
        )
        for checkout in ("first", "second", "first"):
            fixture = tools.root / checkout / "tvx"
            fixture.mkdir(parents=True, exist_ok=True)
            write_compose(fixture)
            run("run", str(fixture), str(tools.root / f"out-{checkout}"), "f05", env=tools.env())
        projects = (tools.root / "calls.log.project").read_text().split()
        self.assertEqual(len(set(filter(None, projects))), 2, projects)

    def test_the_peer_of_a_linked_product_moves_with_its_port_offset(self) -> None:
        tools = FakeTools(self)
        fixture = tools.root / "tvx"
        fixture.mkdir()
        (tools.root / "tvx-peer").mkdir()
        write_compose(fixture)
        run("run", str(fixture), str(tools.root / "out"), "suite-link", env=tools.env())
        override = (tools.root / "out/compose.override.yaml").read_text()
        self.assertIn("http://localhost:8198", override)
        self.assertNotIn(":8098", override)


class TraceE2eUsageTest(unittest.TestCase):
    def test_missing_arguments_print_usage(self) -> None:
        code, output = run("run")
        self.assertEqual(code, 2)
        self.assertIn("scripts/trace-e2e.sh run FIXTURE OUT SCENARIO [REVERT]", output)

    def test_unknown_scenario_is_rejected_before_docker(self) -> None:
        with tempfile.TemporaryDirectory() as fixture, tempfile.TemporaryDirectory() as out:
            code, output = run("run", fixture, out, "meteor")
        self.assertEqual(code, 2)
        self.assertIn("unknown scenario meteor", output)

    def test_a_revert_of_another_scenario_is_a_usage_error(self) -> None:
        with tempfile.TemporaryDirectory() as fixture, tempfile.TemporaryDirectory() as out:
            code, output = run("run", fixture, out, "sync", "joblease-attempt")
        self.assertEqual(code, 2)
        self.assertIn("revert joblease-attempt belongs to scenario f05", output)

    def test_a_browser_scenario_without_a_built_web_app_is_a_setup_error(self) -> None:
        with tempfile.TemporaryDirectory() as fixture, tempfile.TemporaryDirectory() as out:
            code, output = run("run", fixture, out, "refresh-cancel", "bff-inline-refresh")
        self.assertEqual(code, 2)
        self.assertIn("web/dist is missing", output)


class TraceE2ePlatformTest(unittest.TestCase):
    def setUp(self) -> None:
        self.tools = FakeTools(self)
        self.parent = self.tools.root / "fixtures"

    def test_platform_fixture_adds_platform_and_skips_the_web_install(self) -> None:
        code, output = run("platform-fixture", str(self.parent), "tvp", env=self.tools.env())
        self.assertEqual(code, 0, output)
        calls = self.tools.calls()
        self.assertEqual(len(calls), 2, calls)
        self.assertTrue(calls[0].startswith("cargo wrapper= build"), calls)
        self.assertEqual(
            calls[1],
            f"baukit new tvp --backend --platform --worker --web --auth oidc --dir {self.parent} "
            f"--baukit-path {ROOT / 'rust'}",
        )

    def test_platform_fixture_stops_when_the_build_fails(self) -> None:
        env = self.tools.env(FAKE_BUILD_FAILS="1")
        code, output = run("platform-fixture", str(self.parent), "tvp", env=env)
        self.assertNotEqual(code, 0, output)
        self.assertEqual(len(self.tools.calls()), 1)

    def override(self, scenario: str, services: tuple[str, ...] = TRACED) -> str:
        fixture = self.tools.root / "tvp-app"
        fixture.mkdir(exist_ok=True)
        write_compose(fixture, services)
        out = self.tools.root / f"out-{scenario}"
        env = self.tools.env(TRACE_E2E_PROJECT="tvp-e2e")
        code, output = run("run", str(fixture), str(out), scenario, env=env)
        self.assertEqual(code, 2, output)
        return (out / "compose.override.yaml").read_text()

    def test_suite_peer_leaves_puts_only_the_api_in_hub_mode(self) -> None:
        override = self.override("suite-peer-leaves")
        api = override.split("  trace-api:")[1].split("  trace-worker-1:")[0]
        self.assertIn("TVP_APP__PLATFORM__RECEIVER_SECRET:", api)
        self.assertIn('TVP_APP__PLATFORM_HUB__ALLOW_LOCAL_HTTP: "true"', api)
        self.assertEqual(override.count("RECEIVER_SECRET"), 1)

    def test_membership_cache_runs_the_hub_next_to_the_api(self) -> None:
        override = self.override("membership-cache")
        api = override.split("  trace-api:")[1].split("  trace-worker-1:")[0]
        hub = override.split("  trace-hub:")[1]
        self.assertIn("TVP_APP__PLATFORM_HUB__API_URL: http://localhost:8097", api)
        self.assertIn("TVP_APP__PLATFORM_HUB__IDENTITY_DOMAIN:", api)
        self.assertIn("HUB_LISTEN: 127.0.0.1:8097", hub)
        self.assertIn("HUB_API_URL: http://localhost:8000\n", hub)
        self.assertIn("network_mode: service:trace-net", hub)

    def test_the_api_of_a_linked_product_gets_its_peer_in_every_scenario(self) -> None:
        self.assertNotIn("SUITE_LINK_SETTINGS", self.override("two-workers"))
        (self.tools.root / "tvp-app-peer").mkdir()
        api = self.override("f05").split("  trace-api:")[1].split("  trace-worker-1:")[0]
        self.assertIn("SUITE_LINK_SETTINGS:", api)

    def test_the_linked_products_reach_each_other_on_the_ports_inside_their_network(self) -> None:
        (self.tools.root / "tvp-app-peer").mkdir()
        override = self.override("suite-link", ("keycloak", *TRACED))
        peer = override.split("  peer-api:")[1]
        self.assertIn('"alpha": {"api_url": "http://localhost:8000"', peer)
        self.assertIn("- 127.0.0.1:8198:8198\n", override)

    def test_other_scenarios_keep_the_api_standalone(self) -> None:
        self.assertNotIn("RECEIVER_SECRET", self.override("two-workers"))

    def test_postgres_takes_a_free_loopback_port_instead_of_the_fixture_port(self) -> None:
        postgres = self.override("two-workers").split("  postgres:")[1]
        self.assertIn("ports: !override\n      - 127.0.0.1::5432\n", postgres)

    def test_no_scenario_defines_a_service_twice(self) -> None:
        (self.tools.root / "tvp-app-peer").mkdir()
        built_web = self.tools.root / "tvp-app/web/dist"
        built_web.mkdir(parents=True)
        (built_web / "index.html").touch()
        listed = re.search(r'^SCENARIOS="([^"]+)"', SCRIPT.read_text(), re.M)
        assert listed is not None
        for scenario in listed[1].split():
            with self.subTest(scenario):
                override = self.override(scenario, ("keycloak", *TRACED))
                services = re.findall(r"^  (\S+):$", override, re.M)
                self.assertEqual("keycloak" in services, scenario == "suite-link")
                self.assertEqual(len(services), len(set(services)), services)


class TraceE2eImagesTest(unittest.TestCase):
    def setUp(self) -> None:
        self.tools = FakeTools(self)

    def test_backend_fixture_has_neither_web_nor_auth(self) -> None:
        parent = self.tools.root / "fixtures"
        code, output = run("backend-fixture", str(parent), "tvb", env=self.tools.env())
        self.assertEqual(code, 0, output)
        self.assertEqual(
            self.tools.calls()[-1],
            f"baukit new tvb --backend --worker --dir {parent} --baukit-path {ROOT / 'rust'}",
        )

    def run_bake(self, **extra_env: str) -> tuple[list[str], dict]:
        fixture = self.tools.root / "tvb"
        fixture.mkdir(exist_ok=True)
        captured = self.tools.root / "captured-bake.json"
        fake_docker = (
            "#!/bin/sh\n"
            'echo "docker $*" >>"$FAKE_LOG"\n'
            + ANSWER_CONFIG
            + 'if [ "$1" = buildx ] && [ "$2" = bake ]; then\n'
            '  cp -- "$4" "$CAPTURED_BAKE"\n'
            "fi\n"
        )
        self.tools.replace("docker", fake_docker)
        self.tools.replace("rsync", "#!/bin/sh\n")
        code, output = run(
            "images",
            str(fixture),
            "repo/x",
            "local",
            env=self.tools.env(CAPTURED_BAKE=str(captured), **extra_env),
        )
        self.assertEqual(code, 0, output)
        return self.tools.calls(), json.loads(captured.read_text())

    def test_images_builds_each_process_in_one_bake_invocation(self) -> None:
        calls, bake = self.run_bake()
        self.assertEqual(len(calls), 1, calls)
        self.assertIn("docker buildx bake --file ", calls[0])
        self.assertIn(f" --allow=fs.read={(self.tools.root / 'tvb').resolve()} ", calls[0])
        self.assertTrue(calls[0].endswith(" --load default"), calls[0])
        self.assertEqual(bake["group"]["default"]["targets"], ["api", "worker", "migrate"])
        for target, image in (
            ("api", "repo/x:local"),
            ("worker", "repo/x-worker:local"),
            ("migrate", "repo/x-migrate:local"),
        ):
            spec = bake["target"][target]
            self.assertEqual(spec["target"], target)
            self.assertEqual(spec["tags"], [image])
            self.assertEqual(spec["args"]["BAUKIT_TRACE_VALIDATION"], "1")
            self.assertEqual(spec["args"]["BAUKIT_DESTINATION"], str(ROOT / "rust"))
            self.assertNotIn("cache-from", spec)
            self.assertNotIn("cache-to", spec)

    def test_a_stopped_image_build_removes_its_bake_file(self) -> None:
        fixture = self.tools.root / "tvb"
        fixture.mkdir()
        bake_files = self.tools.root / "bake-files"
        bake_files.mkdir()
        self.tools.replace("rsync", "#!/bin/sh\n")
        build_started = self.tools.root / "build-started"
        self.tools.replace(
            "docker", f"#!/bin/sh\n: >{shlex.quote(str(build_started))}\nexec /bin/sleep 60\n"
        )
        env = self.tools.env(TMPDIR=str(bake_files))
        for signum in (signal.SIGHUP, signal.SIGINT, signal.SIGTERM):
            self.addCleanup(signal.signal, signum, signal.signal(signum, signal.SIG_DFL))
            with self.subTest(signal=signum):
                command = ["bash", str(SCRIPT), "images", str(fixture), "repo/x", "local"]
                with start_process(command, env=env, start_new_session=True) as process:
                    wait_for(build_started.exists)
                    self.assertNotEqual(list(bake_files.iterdir()), [])
                    os.killpg(process.pid, signum)
                    self.assertEqual(process.wait(timeout=30), 128 + signum)
                self.assertEqual(list(bake_files.iterdir()), [])
                build_started.unlink()

    def test_images_shares_one_buildkit_cache_scope_across_targets(self) -> None:
        _, gha_bake = self.run_bake(
            BAUKIT_BUILDKIT_CACHE_FROM="type=gha,scope=platform-e2e",
            BAUKIT_BUILDKIT_CACHE_TO="type=gha,mode=max,scope=platform-e2e",
            CARGO_BUILD_JOBS="2",
        )
        for target in ("api", "worker", "migrate"):
            spec = gha_bake["target"][target]
            self.assertEqual(spec["cache-from"], ["type=gha,scope=platform-e2e-trace-fixture"])
            self.assertEqual(spec["args"]["CARGO_BUILD_JOBS"], "2")
            if target == "api":
                self.assertEqual(
                    spec["cache-to"], ["type=gha,mode=max,scope=platform-e2e-trace-fixture"]
                )
            else:
                self.assertNotIn("cache-to", spec)

        _, local_bake = self.run_bake(
            BAUKIT_BUILDKIT_CACHE_FROM="type=local,src=/tmp/bk-cache",
            BAUKIT_BUILDKIT_CACHE_TO="type=local,dest=/tmp/bk-cache,mode=max",
        )
        for target in ("api", "worker", "migrate"):
            spec = local_bake["target"][target]
            self.assertEqual(spec["cache-from"], ["type=local,src=/tmp/bk-cache/trace-fixture"])
            self.assertNotIn("CARGO_BUILD_JOBS", spec["args"])
            if target == "api":
                self.assertEqual(
                    spec["cache-to"], ["type=local,dest=/tmp/bk-cache/trace-fixture,mode=max"]
                )
            else:
                self.assertNotIn("cache-to", spec)

        _, reg_bake = self.run_bake(
            BAUKIT_BUILDKIT_CACHE_FROM="type=registry,ref=ghcr.io/org/cache:main",
            BAUKIT_BUILDKIT_CACHE_TO="type=registry,ref=ghcr.io/org/cache:main,mode=max",
        )
        for target in ("api", "worker", "migrate"):
            spec = reg_bake["target"][target]
            self.assertEqual(
                spec["cache-from"], ["type=registry,ref=ghcr.io/org/cache:main-trace-fixture"]
            )
            if target == "api":
                self.assertEqual(
                    spec["cache-to"],
                    ["type=registry,ref=ghcr.io/org/cache:main-trace-fixture,mode=max"],
                )
            else:
                self.assertNotIn("cache-to", spec)


GATE_CURL = """#!/bin/sh
echo "curl $*" >>"$FAKE_LOG"
case " $* " in
  *"/sync/items"*)
    if [ -z "${FAKE_LOST_PULLS:-}" ]; then
      mkdir -p "$BAUKIT_TRACE_HOST_DIR/SyncPull"
      echo '{"model":"SyncPull","event":"Finish"}' >>"$BAUKIT_TRACE_HOST_DIR/SyncPull/api-0.ndjson"
    fi
    echo '{"changes":[],"nextRevision":4,"nextId":"","horizonRevision":4,"more":false}'
    ;;
  *) echo '{"id":"7c0a7ad8-57b7-4b0a-9d0e-0d8f9b0f2f11"}' ;;
esac
"""
# Plays Compose and PostgreSQL. The purge of f05 moves on when its workers pause and resume.
# FAKE_FAILS names the calls that exit 9, by their number.
GATE_DOCKER = (
    """#!/bin/sh
echo "docker $*" >>"$FAKE_LOG"
case " ${FAKE_FAILS:-} " in *" $(grep -c '^docker ' "$FAKE_LOG") "*) exit 9 ;; esac
"""
    + ANSWER_CONFIG
    + """
purge=$FAKE_LOG.purge
case "$*" in
  *to_regclass*) echo t ;;
  *"string_agg(DISTINCT"*) echo "w1 w2" ;;
  *"count(*) FROM baukit_trace_events"*) echo 3 ;;
  *"count(*)"*) echo 0 ;;
  *"RETURNING id"*)
    [ -z "${FAKE_NO_FAULT:-}" ] || exit 0
    echo job-1
    echo running attempt 1 >"$purge"
    ;;
  *"SELECT status"*) cat "$purge" ;;
  *" unpause trace-worker-1") echo job-1 >"$purge.lost" ;;
  *" unpause trace-worker-2")
    state=running
    [ ! -e "$purge.lost" ] || state=succeeded
    echo "$state attempt 2" >"$purge"
    ;;
  *" logs "*trace-worker-1) [ ! -e "$purge.lost" ] || echo "worker lost the job lease job-1" ;;
  *" logs "*trace-idp-delay)
    [ -z "${FAKE_NO_FAULT:-}" ] || exit 0
    echo "upstream answered 200 to a refresh grant"
    echo "releasing the held refresh answer"
    ;;
  *" --profile peer logs "*) printf '%s\n' "${FAKE_SERVICE_LOG:-}" ;;
  *" up -d --wait "*) [ -z "${FAKE_UP_FAILS:-}" ] || exit 1 ;;
  *" run --rm trace-export")
    write_events() {
      for event in $2; do printf '{"model":"%s","event":"%s"}\n' "$1" "$event"; done
    }
    cd "$BAUKIT_TRACE_HOST_DIR"
    write_events JobLease "${FAKE_JOB_EVENTS:-Claim Claim Complete}" >database.ndjson
    mkdir -p BffSessionFamily
    write_events BffSessionFamily "${FAKE_SESSION_EVENTS:-CommitStore Begin Replay}" \
      >BffSessionFamily/refresh.ndjson
    exit "${FAKE_EXPORT_STATUS:-0}"
    ;;
esac
"""
)
# Plays the browser run of `stack`, which signs out, erases an account and pulls twice.
# As in the API, the requests of several tests at once run out of the model's tabs.
STACK_PYTHON = f"""#!/bin/sh
case "$1" in */loopback_relay.py) ;; *) exec {sys.executable} "$@" ;; esac
write_events() {{
  mkdir -p "$BAUKIT_TRACE_HOST_DIR/$1"
  for event in $2; do
    printf '{{"model":"%s","event":"%s"}}\\n' "$1" "$event"
  done >>"$BAUKIT_TRACE_HOST_DIR/$1/api-0.ndjson"
}}
case "$*" in
  *"--workers 1"*) write_events BffSessionFamily "CommitStore Logout" ;;
  *) write_events BffSessionFamily "Overflow" ;;
esac
if [ -n "${{FAKE_FOURTH_REQUEST:-}}" ]; then
  echo '{{"model":"BffSessionFamily","event":"Logout","args":{{"tab":"overflow"}}}}' \
    >>"$BAUKIT_TRACE_HOST_DIR/BffSessionFamily/api-0.ndjson"
fi
write_events SyncPull "Finish Erase Finish"
write_events ErasureSaga "EraseCommit Inline"
"""
# Answers the session routes of the API. As in the API, a first exchange sets the cookie and writes
# no line, and only a refresh with that cookie writes CommitStore.
STACK_PKCE_HELPER = """import email.message, io, json, os
import urllib.error, urllib.request, urllib.response
from http.cookiejar import DefaultCookiePolicy
from pathlib import Path

class LocalDevelopmentCookiePolicy(DefaultCookiePolicy):
    def return_ok_secure(self, cookie, request): return True
class CallbackRedirectHandler(urllib.request.BaseHandler):
    handler_order = 100
    def __init__(self, redirect): pass
    def http_open(self, request):
        headers = email.message.Message()
        route = request.full_url.rpartition("/auth/session/")[2]
        sent = {name.lower(): value for name, value in request.header_items()}
        assert sent["x-baukit-session"] == "1", sent
        assert sent["origin"] == "http://localhost:5173", sent
        if route == "exchange":
            body = json.loads(request.data)
            assert body == {"code": "c", "codeVerifier": "v", "redirectUri": "r"}, body
            headers["Set-Cookie"] = "__Host-session=s1; Path=/; Secure; HttpOnly; SameSite=Lax"
        elif route != "refresh" or sent.get("cookie") != "__Host-session=s1":
            raise urllib.error.HTTPError(request.full_url, 401, "session expired", headers, None)
        elif "FAKE_LOST_COMMIT" not in os.environ:
            trace = Path(os.environ["BAUKIT_TRACE_HOST_DIR"], "BffSessionFamily/api-0.ndjson")
            with trace.open("a") as lines:
                lines.write('{"model":"BffSessionFamily","event":"CommitStore"}\\n')
        response = urllib.response.addinfourl(
            io.BytesIO(b'{"accessToken": "token"}'), headers, request.full_url, 200)
        response.msg = "OK"
        return response
class LoginRequest:
    def __init__(self, **fields): self.fields = fields
def discover(client, issuer): return {}
def open_json(client, request): return {"access_token": "keycloak"}
def login(client, metadata, request):
    grant = b"code=c&code_verifier=v&redirect_uri=r"
    return open_json(client, urllib.request.Request("http://keycloak/token", grant))["access_token"]
"""
GATE_BAUKIT = """#!/bin/sh
printf '%s\\n' "$FAKE_COLLECT"
exit "$FAKE_COLLECT_STATUS"
"""


SIGNALLED_DOWN = """import os, signal, time
signal.signal(signal.SIGTERM, signal.SIG_DFL)
os.killpg(os.getpgid(os.getppid()), signal.SIGTERM)
time.sleep(0.2)
with open(os.environ["FAKE_LOG"], "a") as log:
    log.write("removed\\n")
"""


def refused(model: str, verdict: str, event: str) -> str:
    failed = f"FAIL  out/{model}/part-0.ndjson: expected accepted, got {verdict}"
    return f'{failed}\nline 2: {{"event":"{event}"}}\nevent: {event}'


def wait_for(condition: Callable[[], object]) -> None:
    deadline = time.monotonic() + 30
    while not condition():
        if time.monotonic() > deadline:
            raise TimeoutError
        time.sleep(0.05)


class TraceE2eFixtureGateTest(unittest.TestCase):
    def setUp(self) -> None:
        self.tools = FakeTools(self)
        self.tools.replace("docker", GATE_DOCKER)
        self.tools.replace("curl", GATE_CURL)
        self.tools.replace("rsync", "#!/bin/sh\n")
        self.tools.replace("sleep", "#!/bin/sh\n")
        self.tools.replace("baukit", GATE_BAUKIT)
        self.fixture = self.tools.root / "tvg"
        self.fixture.mkdir()

    def gate(
        self, services: tuple[str, ...], collected: str, status: int = 0, **extra: str
    ) -> tuple[int, str]:
        return self.scenario(services, collected, status, "fixture-gate", **extra)

    def scenario(
        self, services: tuple[str, ...], collected: str, status: int, *scenario: str, **extra: str
    ) -> tuple[int, str]:
        write_compose(self.fixture, services)
        for state in self.tools.root.glob("calls.log*"):
            state.unlink()
        env = self.tools.env(
            BAUKIT_BIN=str(self.tools.bin / "baukit"),
            FAKE_COLLECT=collected,
            FAKE_COLLECT_STATUS=str(status),
            **extra,
        )
        return run("run", str(self.fixture), str(self.tools.root / "out"), *scenario, env=env)

    def test_a_backend_without_workers_needs_only_syncpull(self) -> None:
        code, output = self.gate(TRACED[:2], "ok out/SyncPull/part-0.ndjson")
        self.assertEqual(code, 0, output)
        up = next(call for call in self.tools.calls() if " up -d --wait " in call)
        self.assertTrue(up.endswith("--wait trace-api"), up)
        self.assertFalse([call for call in self.tools.calls() if "authorization" in call])

    def test_requests_go_to_the_api_port_of_the_generated_product(self) -> None:
        code, output = self.gate(TRACED[:2], "ok out/SyncPull/part-0.ndjson")
        self.assertEqual(code, 0, output)
        requests = [call for call in self.tools.calls() if call.startswith("curl ")]
        self.assertTrue(requests, self.tools.calls())
        for call in requests:
            self.assertIn("http://localhost:8180/", call)

    def test_a_backend_with_workers_needs_joblease_too(self) -> None:
        code, output = self.gate(TRACED, "ok out/SyncPull/part-0.ndjson")
        self.assertEqual(code, 3, output)
        self.assertIn("collect accepted no JobLease trace", output)
        accepted = "ok out/SyncPull/part-0.ndjson\nok out/JobLease/part-0.ndjson"
        code, output = self.gate(TRACED, accepted)
        self.assertEqual(code, 0, output)

    def test_a_rejected_trace_fails_and_prints_the_first_unmatched_line(self) -> None:
        rejected = (
            "ok out/JobLease/part-0.ndjson\n"
            "FAIL  out/SyncPull/part-0.ndjson: expected accepted, got rejected at line 3\n"
            'line 3: {"event":"Write"}'
        )
        code, output = self.gate(TRACED, rejected, status=1)
        self.assertEqual(code, 4, output)
        self.assertIn('line 3: {"event":"Write"}', output)

    def test_a_collect_without_a_verdict_is_a_setup_error(self) -> None:
        for collected in (
            "trace-check.sh failed without a verdict",
            "FAIL  out/JobLease/part-0.ndjson: expected accepted, got timeout after 60s",
        ):
            with self.subTest(collected=collected):
                self.assertEqual(self.gate(TRACED, collected, status=1)[0], 2)

    def test_a_scenario_whose_fault_never_happened_fails_with_good_traces(self) -> None:
        code, output = self.scenario(
            TRACED, "ok out/JobLease/part-0.ndjson", 0, "f05", FAKE_NO_FAULT="1"
        )
        self.assertEqual(code, 1, output)
        self.assertIn("result=the scenario failed", output)

    def revert_f05(self, collected: str, status: int, **extra: str) -> tuple[int, str]:
        backend = self.fixture / "backend"
        backend.mkdir(exist_ok=True)
        (backend / "Cargo.toml").write_text(f'path = "{ROOT}/rust/crates/baukit-jobs"\n')
        (self.tools.bin / "rsync").unlink(missing_ok=True)
        return self.scenario(TRACED, collected, status, "f05", "joblease-attempt", **extra)

    def test_a_revert_passes_only_when_its_model_rejects_the_event_of_its_design(self) -> None:
        own = refused("JobLease", "rejected at line 2", "Complete")
        for collected, expected in (
            (own, 0),
            (f"{own}\n{own}", 0),
            (refused("JobLease", "rejected at line 2", "Extend"), 0),
            (refused("SyncPull", "rejected at line 2", "Extend"), 4),
            (refused("JobLease", "rejected at line 2", "Claim"), 4),
            (refused("JobLease", "invalid at line 2: unknown event", "Complete"), 4),
            (refused("SyncPull", "rejected at line 2", "Complete"), 4),
            (own + "\n" + refused("SyncPull", "rejected at line 2", "Write"), 4),
            ("FAIL  out/JobLease/part-0.ndjson: expected accepted, got timeout after 60s", 2),
            (own + "\nFAIL  out/JobLease/z.ndjson: expected accepted, got timeout after 60s", 2),
        ):
            with self.subTest(collected=collected):
                code, output = self.revert_f05(collected, 1)
                self.assertEqual(code, expected, output)

    def test_the_guide_lists_the_event_of_every_revert(self) -> None:
        targets = re.findall(
            r'^    ([a-z-]+)\) echo "[a-z0-9-]+ (\w+) ([\w|]+)" ;;$', SCRIPT.read_text(), re.M
        )
        guide = (ROOT / "docs/guide/jobs.md").read_text()
        reverts = re.search(r'^REVERTS="([^"]+)"', SCRIPT.read_text(), re.M)[1].split()
        self.assertEqual(sorted(name for name, _, _ in targets), sorted(reverts))
        for name, model, events in targets:
            listed = " or ".join(f"`{event}`" for event in events.split("|"))
            self.assertIn(f"| `{name}` | {model} | {listed} |", guide)

    def test_a_revert_is_not_caught_when_the_scenario_stopped_before_its_fault(self) -> None:
        own = refused("JobLease", "rejected at line 2", "Complete")
        code, output = self.revert_f05(own, 1, FAKE_NO_FAULT="1")
        self.assertEqual(code, 1, output)
        self.assertIn("stopped before its fault", output)

    def test_a_scenario_that_fails_after_its_fault_still_catches_a_revert(self) -> None:
        own = refused("JobLease", "rejected at line 2", "Complete")
        self.assertEqual(self.revert_f05(own, 1)[0], 0)
        stop = self.call_number(" stop trace-worker-1 ")
        code, output = self.revert_f05(own, 1, FAKE_FAILS=stop)
        self.assertEqual(code, 0, output)
        self.assertIn("scenario_exit=9", output)

    def call_number(self, text: str) -> str:
        calls = [call for call in self.tools.calls() if call.startswith("docker ")]
        return str(1 + next(number for number, call in enumerate(calls) if text in call))

    def test_a_cut_trace_export_is_a_setup_error(self) -> None:
        accepted = "ok out/SyncPull/part-0.ndjson\nok out/JobLease/part-0.ndjson"
        for extra in (
            {"FAKE_JOB_EVENTS": "Claim Complete", "FAKE_EXPORT_STATUS": "9"},
            {"FAKE_EXPORT_STATUS": "9"},
            {"FAKE_JOB_EVENTS": "Claim Complete"},
            {"FAKE_JOB_EVENTS": "Claim Claim Claim Complete"},
        ):
            with self.subTest(extra=extra):
                code, output = self.scenario(TRACED, accepted, 0, "fixture-gate", **extra)
                self.assertEqual(code, 2, output)
                self.assertIn("result=the trace export failed or is incomplete", output)

    def test_a_trace_without_its_closing_event_is_not_accepted(self) -> None:
        accepted = "ok out/SyncPull/part-0.ndjson\nok out/JobLease/part-0.ndjson"
        self.assertEqual(self.scenario(TRACED, accepted, 0, "f05")[0], 0)
        code, output = self.scenario(
            TRACED, accepted, 0, "f05", FAKE_JOB_EVENTS="Claim Complete Claim"
        )
        self.assertEqual(code, 3, output)
        self.assertIn("result=no JobLease trace holds Claim Claim Complete", output)
        code, output = self.scenario(TRACED, accepted, 0, "fixture-gate", FAKE_LOST_PULLS="1")
        self.assertEqual(code, 3, output)
        self.assertRegex(output, r"result=no SyncPull trace holds Finish( Finish)* in this order")

    def test_a_refresh_after_the_grace_window_ends_with_a_new_cookie(self) -> None:
        dist = self.fixture / "web/dist"
        dist.mkdir(parents=True)
        (dist / "index.html").touch()
        lapsed = "Begin IdpRefresh CommitStore Begin GraceLapse"
        for events, expected in (
            ("Begin IdpRefresh CommitStore Begin Replay", 0),
            ("Begin IdpRefresh CommitStore Begin", 3),
            (f"{lapsed} RecoverHead CommitStore", 0),
            (f"{lapsed} RecoverHead", 3),
            (lapsed, 3),
        ):
            with self.subTest(events=events):
                code, output = self.scenario(
                    TRACED,
                    "ok out/BffSessionFamily/part-0.ndjson",
                    0,
                    "refresh-cancel",
                    FAKE_SESSION_EVENTS=events,
                )
                self.assertEqual(code, expected, output)

    def test_the_browser_scenario_ends_with_a_line_of_every_lossy_trace(self) -> None:
        self.tools.replace("python3", STACK_PYTHON)
        (self.fixture / "scripts").mkdir()
        (self.fixture / "scripts/pkce-login.py").write_text(STACK_PKCE_HELPER)
        (self.fixture / "web/dist").mkdir(parents=True)
        (self.fixture / "web/dist/index.html").touch()
        models = ("JobLease", "BffSessionFamily", "SyncPull")
        accepted = "\n".join(f"ok out/{model}/part-0.ndjson" for model in models)
        services = ("keycloak", *TRACED)
        code, output = self.scenario(services, accepted, 0, "stack")
        self.assertEqual(code, 0, output)
        rejected = (
            "FAIL out/BffSessionFamily/part-0.ndjson: expected accepted, got rejected at line 4\n"
            "event: Logout"
        )
        code, output = self.scenario(services, rejected, 1, "stack", FAKE_FOURTH_REQUEST="1")
        self.assertEqual(code, 2, output)
        self.assertIn("result=more than three session requests ran at once", output)
        code, output = self.scenario(services, accepted, 0, "stack", FAKE_LOST_PULLS="1")
        self.assertEqual(code, 3, output)
        self.assertIn("no SyncPull trace holds Finish Finish Finish in this order", output)
        code, output = self.scenario(services, accepted, 0, "stack", FAKE_LOST_COMMIT="1")
        self.assertEqual(code, 3, output)
        lost = "no BffSessionFamily trace holds CommitStore CommitStore in this order"
        self.assertIn(lost, output)

    def test_a_process_that_reports_lost_events_is_a_setup_error(self) -> None:
        accepted = "ok out/SyncPull/part-0.ndjson\nok out/JobLease/part-0.ndjson"
        text = re.search(r'^TRACE_LOST="([^"]+)"$', SCRIPT.read_text(), re.M)[1]
        sink = (ROOT / "rust/crates/baukit-trace/src/sink.rs").read_text()
        self.assertIn(f'TRACE_LOST_MESSAGE: &str = "{text}";', sink)
        line = f"trace-api-1  | {text}: trace file /traces/SyncPull/api-0.ndjson: no space left"
        code, output = self.gate(TRACED, accepted, FAKE_SERVICE_LOG=line)
        self.assertEqual(code, 2, output)
        self.assertIn(line, output)
        self.assertIn("result=a traced process lost trace events", output)

    def test_no_failed_command_ends_in_an_accepted_run(self) -> None:
        accepted = "ok out/SyncPull/part-0.ndjson\nok out/JobLease/part-0.ndjson"
        # A poll asks again after an error, and the cleanup after the result changes nothing.
        polls = (
            "SELECT status",
            " logs --no-color trace-worker-1",
            "count(*) FROM job_outbox",
            "SELECT line FROM",
            "label=dev.baukit.trace-e2e.product",
        )
        for scenario in ("fixture-gate", "two-workers", "f05"):
            code, output = self.scenario(TRACED, accepted, 0, scenario)
            self.assertEqual(code, 0, output)
            calls = [call for call in self.tools.calls() if call.startswith("docker ")]
            last = max(number for number, call in enumerate(calls) if " down " in call)
            for number, call in enumerate(calls[:last], start=1):
                if any(poll in call for poll in polls):
                    continue
                with self.subTest(scenario=scenario, call=call):
                    code, output = self.scenario(
                        TRACED, accepted, 0, scenario, FAKE_FAILS=str(number)
                    )
                    self.assertIn(code, (1, 2), output)

    def project_lock_is_free(self) -> bool:
        (lock,) = (self.tools.root / "cache/baukit/trace-e2e-projects").iterdir()
        with open(lock, "rb") as file:
            try:
                fcntl.flock(file, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                return False
        return True

    def terminated_run(self) -> None:
        self.tools.replace("sleep", '#!/bin/sh\necho $$ >"$FAKE_LOG.pid"\nexec /bin/sleep 60\n')
        write_compose(self.fixture)
        env = self.tools.env(BAUKIT_BIN=str(self.tools.bin / "baukit"))
        command = [
            "bash",
            str(SCRIPT),
            "run",
            str(self.fixture),
            str(self.tools.root / "out"),
            "f05",
        ]
        pid_file = self.tools.root / "calls.log.pid"
        with start_process(
            command, env=env, stdout=subprocess.PIPE, text=True, start_new_session=True
        ) as process:
            wait_for(lambda: pid_file.exists() and pid_file.read_text().strip())
            self.assertFalse(self.project_lock_is_free())
            process.terminate()
            output, _ = process.communicate(timeout=30)
        self.assertTrue(self.project_lock_is_free())
        self.assertEqual(process.returncode, -signal.SIGTERM, output)
        self.assertNotIn("result=", output)
        self.assertFalse(Path(f"/proc/{pid_file.read_text().strip()}").exists())

    def test_a_terminated_run_ends_its_commands_and_removes_its_project(self) -> None:
        self.terminated_run()
        calls = [call for call in self.tools.calls() if call.startswith("docker compose ")]
        self.assertIn(" down ", calls[-1])

    def test_a_second_signal_does_not_cut_off_the_cleanup(self) -> None:
        down = self.tools.root / "down.py"
        down.write_text(SIGNALLED_DOWN)
        cleanup = (
            f'[ ! -e "$FAKE_LOG.pid" ] || case "$*" in *" down "*) exec python3 {down} ;; esac\n'
        )
        self.tools.replace("docker", GATE_DOCKER.replace("#!/bin/sh\n", f"#!/bin/sh\n{cleanup}", 1))
        self.terminated_run()
        self.assertIn("removed", self.tools.calls())

    def test_a_barrier_that_nobody_reads_ends_the_scenario(self) -> None:
        self.tools.replace("mkfifo", '#!/bin/sh\nexec /usr/bin/mkfifo -m 200 "$1"\n')
        dist = self.fixture / "web/dist"
        dist.mkdir(parents=True)
        (dist / "index.html").touch()
        code, output = self.scenario(TRACED, "", 0, "delete-during-sync")
        self.assertEqual(code, 1, output)

    def test_a_revert_that_goes_unnoticed_differs_from_one_without_a_trace(self) -> None:
        backend = self.fixture / "backend"
        backend.mkdir()
        (backend / "Cargo.toml").write_text(f'path = "{ROOT}/rust/crates/baukit-auth"\n')
        dist = self.fixture / "web/dist"
        dist.mkdir(parents=True)
        (dist / "index.html").touch()
        (self.tools.bin / "rsync").unlink()
        for model, expected in (("BffSessionFamily", 5), ("JobLease", 3)):
            with self.subTest(model=model):
                collected = f"ok out/{model}/part-0.ndjson"
                code, output = self.scenario(
                    TRACED, collected, 0, "refresh-cancel", "bff-inline-refresh"
                )
                self.assertEqual(code, expected, output)

    def test_an_inline_refresh_is_rejected_at_the_back_off_or_at_the_old_token(self) -> None:
        backend = self.fixture / "backend"
        backend.mkdir()
        (backend / "Cargo.toml").write_text(f'path = "{ROOT}/rust/crates/baukit-auth"\n')
        dist = self.fixture / "web/dist"
        dist.mkdir(parents=True)
        (dist / "index.html").touch()
        (self.tools.bin / "rsync").unlink()
        for event, expected in (("BackOff", 0), ("IdpRefresh", 0), ("CommitStore", 4)):
            with self.subTest(event=event):
                collected = refused("BffSessionFamily", "rejected at line 2", event)
                code, output = self.scenario(
                    TRACED, collected, 1, "refresh-cancel", "bff-inline-refresh"
                )
                self.assertEqual(code, expected, output)

    def test_a_failed_scenario_keeps_the_service_logs_and_the_browser_report(self) -> None:
        report = self.fixture / "web/test-results/spec"
        report.mkdir(parents=True)
        (report / "trace.zip").touch()
        self.scenario(TRACED, "ok out/JobLease/part-0.ndjson", 0, "f05", FAKE_NO_FAULT="1")
        kept = list(self.tools.root.glob("**/test-results/spec/trace.zip"))
        self.assertEqual(len(kept), 2, kept)
        self.assertEqual(len(list(self.tools.root.glob("**/services.log"))), 1)

    def test_services_that_do_not_start_leave_their_logs_and_no_older_report(self) -> None:
        old = self.tools.root / "out/test-results"
        old.mkdir(parents=True)
        code, output = self.gate(
            TRACED, "", FAKE_UP_FAILS="1", FAKE_SERVICE_LOG="keycloak-1 | still starting"
        )
        self.assertEqual(code, 2, output)
        self.assertIn("still starting", (self.tools.root / "out/services.log").read_text())
        self.assertFalse(old.exists())


if __name__ == "__main__":
    unittest.main()
