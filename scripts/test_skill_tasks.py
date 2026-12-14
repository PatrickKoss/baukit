"""Tests for the runner that measures what each agent skill changes. No test starts a real agent."""

from __future__ import annotations

import contextlib
import io
import json
import os
import shlex
import sys
import tempfile
import unittest
from pathlib import Path

import skill_tasks
from process_runner import run_process

SKILL = "baukit-docs"
GREETING = "greeting.txt"
CHECK = ["grep", "-q", "hello", GREETING]
TASK = {
    "prompt": "Write hello into greeting.txt and say what you did.",
    "flags": [],
    "checks": [{"run": CHECK}, {"kept": ["README.txt"]}, {"answer": {"has": ["wrote"]}}],
    "solution": {"run": [["sh", "-c", "echo hello > greeting.txt"]], "answer": "I wrote it."},
}
FOLLOWS_THE_SKILL = f"""
import pathlib, sys
if pathlib.Path(".claude/skills/{SKILL}/SKILL.md").is_file():
    pathlib.Path("{GREETING}").write_text("hello")
print("wrote", sys.argv[1])
"""


class SkillTasksTest(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.out = self.root / "out"

    def write_task(self, **changes: object) -> None:
        directory = self.root / "tasks" / SKILL
        (directory / "plant").mkdir(parents=True, exist_ok=True)
        (directory / "plant" / "README.txt").write_text("keep me", encoding="utf-8")
        (directory / "task.json").write_text(json.dumps({**TASK, **changes}), encoding="utf-8")

    def agent(self, source: str) -> str:
        path = self.root / "agent.py"
        path.write_text(source, encoding="utf-8")
        return f"fake={shlex.join([sys.executable, str(path)])} {{prompt}}"

    def call(self, *arguments: str) -> tuple[int, str]:
        output = io.StringIO()
        places = ["--tasks", str(self.root / "tasks"), "--out", str(self.out)]
        with contextlib.redirect_stdout(output), contextlib.redirect_stderr(output):
            status = skill_tasks.main([*arguments, *places])
        return status, output.getvalue()

    def results(self) -> list[dict]:
        return skill_tasks.load_results(self.out / "results.jsonl")

    def test_reports_the_pass_rate_with_and_without_the_skill(self) -> None:
        self.write_task()
        agent = self.agent(FOLLOWS_THE_SKILL)
        status, output = self.call("run", "--agent", agent, "--runs", "2", "--start")
        self.assertEqual(status, 0, output)
        self.assertIn(f"| {SKILL} | fake | 2/2 | 0/2 | +100 points |", output)
        prompts = {path.read_text() for path in self.out.glob("runs/*/answer.md")}
        self.assertEqual(prompts, {f"wrote {TASK['prompt']}\n"})

    def test_starts_no_agent_without_start(self) -> None:
        self.write_task()
        marker = self.root / "started"
        agent = self.agent(f"open({str(marker)!r}, 'w')")
        status, output = self.call("run", "--agent", agent)
        self.assertEqual(status, 0)
        self.assertIn("6 agent sessions to run", output)
        self.assertFalse(marker.exists())
        self.assertEqual(self.results(), [])

    def test_a_second_run_keeps_the_recorded_sessions(self) -> None:
        self.write_task()
        agent = self.agent(FOLLOWS_THE_SKILL)
        self.call("run", "--agent", agent, "--runs", "1", "--start")
        _, output = self.call("run", "--agent", agent, "--runs", "2", "--start")
        self.assertIn("2 agent sessions to run, 2 already recorded", output)
        self.assertEqual(len(self.results()), 4)

    def test_a_crashed_or_slow_agent_fails_its_session(self) -> None:
        self.write_task()
        solved = f"open('{GREETING}', 'w').write('hello'); print('wrote')"
        for source, reason in {
            f"{solved}; raise SystemExit(3)": "the agent exited 3",
            "import time; time.sleep(30)": "the agent ran longer than 1 s",
        }.items():
            with self.subTest(reason):
                self.out = self.root / f"out-{len(source)}"
                agent = self.agent(source)
                self.call("run", "--agent", agent, "--runs", "1", "--timeout", "1", "--start")
                for result in self.results():
                    self.assertFalse(result["passed"])
                    self.assertIn(reason, result["failures"])

    def test_verify_accepts_a_task_its_solution_solves(self) -> None:
        self.write_task()
        status, output = self.call("verify")
        self.assertEqual(status, 0, output)
        self.assertIn("1 of 1 tasks", output)

    def test_verify_refuses_a_task_that_proves_nothing(self) -> None:
        self.write_task(checks=[{"run": ["true"]}])
        status, output = self.call("verify")
        self.assertEqual(status, 1)
        self.assertIn("the checks pass without any work", output)

    def test_verify_refuses_a_solution_that_fails_the_checks(self) -> None:
        for change, reason in {
            "echo bye > greeting.txt": "exited 1",
            "echo hello > greeting.txt; rm README.txt": "changed or lost: README.txt",
        }.items():
            with self.subTest(reason):
                solution = {"run": [["sh", "-c", change]], "answer": "I wrote it."}
                self.write_task(solution=solution)
                status, output = self.call("verify")
                self.assertEqual(status, 1)
                self.assertIn(reason, output)

    def test_a_check_must_fail_once_the_bug_is_back(self) -> None:
        bug = {"file": GREETING, "find": "hello", "replace": "bye"}
        self.write_task(checks=[{"run": CHECK, "mutate": [bug]}])
        self.assertEqual(self.call("verify")[0], 0)
        self.write_task(checks=[{"run": ["test", "-f", GREETING], "mutate": [bug]}])
        status, output = self.call("verify")
        self.assertEqual(status, 1)
        self.assertIn("passes with the bug", output)

    def test_a_file_check_reads_the_wanted_and_the_unwanted_text(self) -> None:
        self.write_task(checks=[{"files": "*.txt", "has": ["^hello$"], "lacks": ["bye"]}])
        self.assertEqual(self.call("verify")[0], 0)
        self.write_task(checks=[{"files": "*.txt", "has": ["^hello$"], "lacks": ["keep"]}])
        status, output = self.call("verify")
        self.assertEqual(status, 1)
        self.assertIn("README.txt matches 'keep'", output)

    def test_a_file_check_without_a_file_fails_even_for_unwanted_text(self) -> None:
        self.write_task(checks=[{"run": CHECK}, {"files": "renamed/*.txt", "lacks": ["bye"]}])
        status, output = self.call("verify")
        self.assertEqual(status, 1)
        self.assertIn("no file matches renamed/*.txt", output)

    def test_verify_without_a_task_fails(self) -> None:
        (self.root / "tasks").mkdir()
        status, output = self.call("verify")
        self.assertEqual(status, 1)
        self.assertIn("no tasks in", output)

    def test_a_check_takes_a_value_from_the_answer(self) -> None:
        check = {
            "run": ["sh", "-c", 'test "$SEED" = 7'],
            "from_answer": r"SEED=(\d+)",
            "env": {"SEED": "{answer}"},
        }
        self.write_task(checks=[check], solution={"answer": "Replay it with SEED=7."})
        self.assertEqual(self.call("verify")[0], 0)
        self.write_task(checks=[check], solution={"answer": "Replay it with SEED=8."})
        self.assertEqual(self.call("verify")[0], 1)

    def test_a_product_is_newer_than_the_shared_build(self) -> None:
        render = self.out / "renders" / "empty" / skill_tasks.PRODUCT
        (render / ".git").mkdir(parents=True)
        (render / "lib.rs").write_text("", encoding="utf-8")
        run_process(["git", "init", "-q"], cwd=render, check=True)
        os.utime(render / "lib.rs", (0, 0))
        (self.out / "target").mkdir()
        newer = ["sh", "-c", 'test lib.rs -nt "$CARGO_TARGET_DIR"']
        self.write_task(checks=[{"run": CHECK}, {"run": newer}])
        status, output = self.call("verify")
        self.assertEqual(status, 0, output)

    def test_refuses_an_unknown_agent_skill_or_check(self) -> None:
        self.write_task()
        self.assertIn("unknown agent other", self.call("run", "--agent", "other")[1])
        self.assertIn("has no {prompt}", self.call("run", "--agent", "fake=true")[1])
        self.assertIn("no task for missing", self.call("verify", "--only", "missing")[1])
        self.write_task(checks=[{"looks": "good"}])
        status, output = self.call("verify")
        self.assertEqual(status, 1)
        self.assertIn("a check of an unknown kind", output)

    def test_the_built_in_agents_get_the_prompt_as_one_argument(self) -> None:
        setup = skill_tasks.Setup(work=self.out, baukit=self.root)
        for command in skill_tasks.agent_commands(list(skill_tasks.AGENTS)).values():
            self.assertIn("a b", skill_tasks.fill_command(command, "a b", setup))

    def test_every_skill_has_a_task_whose_prompt_does_not_name_it(self) -> None:
        tasks = skill_tasks.load_tasks(skill_tasks.TASKS, [])
        skills = {path.parent.name for path in skill_tasks.SKILLS.glob("*/SKILL.md")}
        self.assertEqual({task.skill for task in tasks}, skills)
        for task in tasks:
            self.assertNotIn(task.skill, task.prompt)
            self.assertTrue(task.checks)


if __name__ == "__main__":
    unittest.main()
