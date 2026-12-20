from __future__ import annotations

import importlib.util
import sys
import unittest
from pathlib import Path

E2E = Path(__file__).resolve().parent
REPO = E2E.parent.parent.parent
TESTS_DIR = E2E / "tests"

RUNNER_SPEC = importlib.util.spec_from_file_location(
    "process_runner", REPO / "scripts/process_runner.py"
)
assert RUNNER_SPEC is not None and RUNNER_SPEC.loader is not None
process_runner = importlib.util.module_from_spec(RUNNER_SPEC)
RUNNER_SPEC.loader.exec_module(process_runner)

SPEC = importlib.util.spec_from_file_location("shard", E2E / "shard.py")
assert SPEC is not None and SPEC.loader is not None
shard = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = shard
SPEC.loader.exec_module(shard)


class ShardPartitionTests(unittest.TestCase):
    def setUp(self) -> None:
        self.suites = shard.discover_suites(TESTS_DIR)
        self.assertGreater(len(self.suites), 0)

    def test_union_of_all_shards_equals_all_suites_with_zero_overlap_for_any_n(self) -> None:
        all_names = {suite.name for suite in self.suites}
        for total in range(1, 11):
            with self.subTest(total=total):
                seen: set[str] = set()
                for index in range(1, total + 1):
                    selected = shard.select_shard(self.suites, index, total)
                    names = {suite.name for suite in selected}
                    self.assertEqual(seen & names, set(), f"overlap on shard {index}/{total}")
                    seen |= names
                self.assertEqual(seen, all_names, f"omissions or extras for N={total}")

    def test_partition_is_deterministic_independent_of_input_order(self) -> None:
        forward = shard.partition(self.suites, 3)
        reversed_order = shard.partition(list(reversed(self.suites)), 3)
        self.assertEqual(forward, reversed_order)

    def test_partition_balances_estimated_weights_longest_first(self) -> None:
        for total in (2, 3, 4):
            with self.subTest(total=total):
                buckets = shard.partition(self.suites, total)
                loads = [
                    sum(
                        shard.SUITE_WEIGHTS_SECONDS.get(s.name, shard.DEFAULT_WEIGHT_SECONDS)
                        for s in bucket
                    )
                    for bucket in buckets
                ]
                mean = sum(loads) / total
                self.assertLessEqual(max(loads) - min(loads), mean * 0.25, loads)

    def test_unknown_suite_gets_default_weight_and_is_included(self) -> None:
        extra = [*self.suites, TESTS_DIR / "brand-new-suite"]
        buckets = shard.partition(extra, 2)
        flattened = {suite.name for bucket in buckets for suite in bucket}
        self.assertIn("brand-new-suite", flattened)

    def test_invalid_shard_specs_are_rejected(self) -> None:
        for bad in ("0/2", "3/2", "1/0", "-1/2", "abc", "1/2/3", "1/", "/2", ""):
            with self.subTest(spec=bad), self.assertRaises(ValueError):
                shard.parse_shard(bad)

    def test_cli_outputs_exact_partition_and_exits_2_on_invalid_spec(self) -> None:
        combined: list[str] = []
        for idx in (1, 2):
            result = process_runner.run_process(
                [
                    sys.executable,
                    str(E2E / "shard.py"),
                    "--tests-dir",
                    str(TESTS_DIR),
                    "--shard",
                    f"{idx}/2",
                ],
                capture_output=True,
                text=True,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            combined.extend(result.stdout.splitlines())
        self.assertEqual(len(combined), len(set(combined)))
        self.assertEqual(set(combined), {str(suite) for suite in self.suites})

        bad = process_runner.run_process(
            [
                sys.executable,
                str(E2E / "shard.py"),
                "--tests-dir",
                str(TESTS_DIR),
                "--shard",
                "3/2",
            ],
            capture_output=True,
            text=True,
        )
        self.assertEqual(bad.returncode, 2)
        self.assertIn("ERROR:", bad.stderr)

    def test_every_discovered_suite_has_an_explicit_weight(self) -> None:
        discovered = {suite.name for suite in self.suites}
        self.assertEqual(discovered, set(shard.SUITE_WEIGHTS_SECONDS))

    def test_shards_emit_suites_longest_first_and_pin_full_platform_to_shard_one(self) -> None:
        for total in (1, 2, 3, 4):
            with self.subTest(total=total):
                buckets = shard.partition(self.suites, total)
                shard_one_names = {suite.name for suite in buckets[0]}
                self.assertTrue(shard_one_names >= shard.FULL_PLATFORM_SUITES)
                for bucket in buckets:
                    weights = [
                        shard.SUITE_WEIGHTS_SECONDS.get(s.name, shard.DEFAULT_WEIGHT_SECONDS)
                        for s in bucket
                    ]
                    self.assertEqual(weights, sorted(weights, reverse=True))

    def test_prunable_components_keeps_shard_one_full_and_fails_closed_on_unknown(self) -> None:
        self.assertEqual(shard.prunable_components(self.suites, 1), [])
        for total in (3, 4):
            buckets = shard.partition(self.suites, total)
            self.assertEqual(shard.prunable_components(buckets[0], 1), [])
            for idx in range(2, total + 1):
                bucket = buckets[idx - 1]
                pruned = shard.prunable_components(bucket, idx)
                names = {suite.name for suite in bucket}
                for component in pruned:
                    self.assertTrue(names.isdisjoint(shard.PRUNABLE_COMPONENTS[component]))
        self.assertEqual(
            shard.prunable_components([TESTS_DIR / "flags", TESTS_DIR / "brand-new-suite"], 2),
            [],
        )

    def test_without_args_cli_matches_prunable_components(self) -> None:
        for spec in ("1/4", "2/4", "3/4", "4/4"):
            index, total = shard.parse_shard(spec)
            result = process_runner.run_process(
                [
                    sys.executable,
                    str(E2E / "shard.py"),
                    "--tests-dir",
                    str(TESTS_DIR),
                    "--shard",
                    spec,
                    "--without-args",
                ],
                capture_output=True,
                text=True,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            expected = shard.prunable_components(
                shard.select_shard(self.suites, index, total), index
            )
            self.assertEqual(result.stdout.splitlines(), expected)

    def test_run_sh_parses_shard_and_scopes_cluster_name_and_paths(self) -> None:
        script = (
            f'source "{E2E / "run.sh"}"\n'
            "parse_args --shard 2/3\n"
            'printf "%s\\n%s\\n%s\\n%d\\n%s\\n" '
            '"$cluster_name" "$cluster_lock" "$artifacts_dir" "${#test_dirs[@]}" "${without[*]}"\n'
        )
        result = process_runner.run_process(["bash", "-c", script], capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        cluster, lock, artifacts, count, *rest = result.stdout.splitlines()
        self.assertEqual(cluster, "baukit-platform-e2e-s2of3")
        self.assertTrue(lock.endswith("platform-e2e-s2of3.lock"), lock)
        self.assertTrue(artifacts.endswith("platform-e2e-s2of3"), artifacts)
        self.assertEqual(int(count), len(shard.select_shard(self.suites, 2, 3)))
        expected_without = [
            f"e2e-{c}" for c in shard.prunable_components(shard.select_shard(self.suites, 2, 3), 2)
        ]
        self.assertEqual(rest[0].split() if rest else [], expected_without)

        script_s1 = (
            f'source "{E2E / "run.sh"}"\n'
            "parse_args --shard 1/3\n"
            'printf "%d\\n" "${#without[@]}"\n'
        )
        result_s1 = process_runner.run_process(
            ["bash", "-c", script_s1], capture_output=True, text=True
        )
        self.assertEqual(result_s1.returncode, 0, result_s1.stderr)
        self.assertEqual(result_s1.stdout.strip(), "0")

    def test_run_sh_rejects_combining_shard_with_suite_or_three_nodes(self) -> None:
        for args in ("--shard 1/2 --suite smoke", "--shard 1/2 --three-nodes", "--shard 0/2"):
            with self.subTest(args=args):
                script = f'source "{E2E / "run.sh"}"\nparse_args {args}\n'
                result = process_runner.run_process(
                    ["bash", "-c", script], capture_output=True, text=True
                )
                self.assertEqual(result.returncode, 2, result.stdout + result.stderr)


if __name__ == "__main__":
    unittest.main()
