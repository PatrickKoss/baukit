import unittest

import test_android_qa as qa

UNTAGGED = "appId: test\n---\n- launchApp\n"


def tagged(tags):
    return f"appId: test\n{tags}\n---\n- launchApp\n"


class MaestroTagTests(unittest.TestCase):
    setUp = qa.AndroidQaTests.setUp
    executable = qa.AndroidQaTests.executable
    owned = qa.AndroidQaTests.owned
    run_script = qa.AndroidQaTests.run_script
    maestro_runs = qa.AndroidQaTests.maestro_runs
    flow_tree = qa.AndroidQaTests.flow_tree

    def run_flows(self, flows, maestro_args="", maestro='echo "maestro ${*: -1}" >> "$EVENTS"\n'):
        self.owned()
        self.flow_tree({f".maestro/{name}": body for name, body in flows.items()})
        (self.scripts / "local.sh").write_text(f"qa_maestro_args=({maestro_args})\n")
        self.executable(self.tools / "maestro", maestro)
        return self.run_script("run-maestro.sh", "android")

    def test_an_excluded_tag_skips_its_flow(self):
        for maestro_args in ("--exclude-tags=animation", "--exclude-tags slow,animation"):
            with self.subTest(maestro_args=maestro_args):
                self.setUp()
                result = self.run_flows(
                    {
                        "a-preview.yaml": tagged("tags: [animation]"),
                        "b-smoke.yaml": UNTAGGED,
                    },
                    maestro_args,
                )
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(self.maestro_runs(), ["maestro .maestro/b-smoke.yaml"])

    def test_an_included_tag_runs_only_the_flows_that_carry_it(self):
        result = self.run_flows(
            {
                "a-smoke.yaml": tagged("tags:\n  - smoke\n  - auth"),
                "b-preview.yaml": tagged("tags: [animation]"),
                "c-untagged.yaml": UNTAGGED,
            },
            "--include-tags smoke",
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.maestro_runs(), ["maestro .maestro/a-smoke.yaml"])

    def test_without_tag_options_every_flow_runs(self):
        result = self.run_flows(
            {"a-preview.yaml": tagged("tags: [animation]"), "b-smoke.yaml": UNTAGGED}
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            self.maestro_runs(),
            ["maestro .maestro/a-preview.yaml", "maestro .maestro/b-smoke.yaml"],
        )

    def test_flow_sequence_and_block_list_tags_match_alike(self):
        result = self.run_flows(
            {
                "a-sequence.yaml": tagged("tags: ['slow', \"animation\"]  # preview"),
                "b-block.yaml": tagged("tags:\n  - smoke\n  # moving\n  - animation"),
                "b-unindented-block.yaml": tagged("tags:\n- animation"),
                "c-multiline.yaml": tagged("tags: [smoke,\n  animation]"),
                "d-other.yaml": tagged("tags:\n  - smoke\nonFlowStart:\n  - launchApp"),
                "e-later-document.yaml": "appId: test\n---\n- tags: [animation]\n",
            },
            "--exclude-tags=animation",
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            self.maestro_runs(),
            ["maestro .maestro/d-other.yaml", "maestro .maestro/e-later-document.yaml"],
        )

    def test_a_config_file_adds_its_tags(self):
        result = self.run_flows(
            {
                "config.yaml": "excludeTags:\n  - animation\n",
                "a-preview.yaml": tagged("tags: [animation]"),
                "b-smoke.yaml": UNTAGGED,
            },
            "--config .maestro/config.yaml",
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.maestro_runs(), ["maestro .maestro/b-smoke.yaml"])

    def test_no_matching_flow_fails_before_maestro_runs(self):
        result = self.run_flows(
            {"a-preview.yaml": tagged("tags: [animation]"), "b-smoke.yaml": UNTAGGED},
            "--include-tags=smoke --exclude-tags=animation",
        )
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn(
            "qa: Include / Exclude tags did not match any of the 2 flows"
            " (include: smoke; exclude: animation)",
            result.stderr,
        )
        self.assertEqual(self.maestro_runs(), [])

    def test_every_flow_runs_and_the_first_failure_sets_the_status(self):
        result = self.run_flows(
            {name: UNTAGGED for name in ("a-first.yaml", "b-second.yaml", "c-third.yaml")},
            maestro='echo "maestro ${*: -1}" >> "$EVENTS"\n'
            'case "${*: -1}" in *a-first*) exit 3 ;; *b-second*) exit 5 ;; esac\n',
        )
        self.assertEqual(result.returncode, 3, result.stderr)
        self.assertEqual(
            self.maestro_runs(),
            [
                "maestro .maestro/a-first.yaml",
                "maestro .maestro/b-second.yaml",
                "maestro .maestro/c-third.yaml",
            ],
        )

    def run_hooked(self, maestro_args, flows):
        self.owned()
        (self.state / "android-serial").write_text("emulator-5556\nemulator-5558\n")
        self.flow_tree({f".maestro/{name}": body for name, body in flows.items()})
        (self.scripts / "local.sh").write_text(
            f"qa_maestro_args=({maestro_args})\n"
            "qa_maestro_flows() {\n"
            "  if (($1 == 0)); then printf '%s\\n' .maestro/a-preview.yaml .maestro/b-smoke.yaml\n"
            "  else echo .maestro/c-preview.yaml; fi\n"
            "}\n"
        )
        self.executable(self.tools / "maestro", 'echo "maestro ${*: -1}" >> "$EVENTS"\n')
        return self.run_script("run-maestro.sh", "android")

    def test_hooked_flows_apply_the_tags_and_a_shard_may_end_up_empty(self):
        result = self.run_hooked(
            "--exclude-tags=animation",
            {
                "a-preview.yaml": tagged("tags: [animation]"),
                "b-smoke.yaml": UNTAGGED,
                "c-preview.yaml": tagged("tags:\n  - animation"),
            },
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.maestro_runs(), ["maestro .maestro/b-smoke.yaml"])
        self.assertIn("qa: so emulator-5558 runs no flow", result.stderr)

    def test_hooked_flows_fail_when_no_shard_has_a_flow_left(self):
        result = self.run_hooked(
            "--include-tags smoke",
            {name: UNTAGGED for name in ("a-preview.yaml", "b-smoke.yaml", "c-preview.yaml")},
        )
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn("qa: Include / Exclude tags did not match any of the 3 flows", result.stderr)
        self.assertEqual(self.maestro_runs(), [])


if __name__ == "__main__":
    unittest.main()
