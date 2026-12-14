"""Measures what each agent skill changes, with one small task per skill.

Usage: skill_tasks.py verify [--only SKILL[,SKILL...]]
       skill_tasks.py run --agent claude --agent codex [--runs 3] [--start]
       skill_tasks.py report

A task is `agent-skills/tasks/<skill>/task.json`. The runner renders a product, plants the task's
problem, starts the agent in a copy and judges the result with the task's checks. It does this with
the skill in the product and again with the skill removed. `verify` starts no agent. It proves each
task: the checks must fail on the untouched product and pass on the reference solution.

`run` starts agent sessions, which cost money, so it prints how many and stops unless `--start` is
given. A session that already has a result in `--out` does not run again.
"""

from __future__ import annotations

import argparse
import datetime
import json
import os
import re
import shlex
import shutil
import subprocess
import sys
import threading
import time
from collections.abc import Iterator
from contextlib import contextmanager
from dataclasses import dataclass, field
from pathlib import Path

import skill_evals
from process_runner import run_process
from step_count import note

ROOT = Path(__file__).resolve().parents[1]
TASKS = ROOT / "agent-skills" / "tasks"
SKILLS = ROOT / "agent-skills" / "skills"
TASK_FILE = "task.json"
PRODUCT = "shop"
SKILL_ROOTS = (".claude/skills", ".agents/skills")
ARMS = ("with", "without")
DEFAULT_RUNS = 3
DEFAULT_AGENT_TIMEOUT_SECONDS = 1800
CHECK_TIMEOUT_SECONDS = 1800
OUTPUT_TAIL = 2000
PERCENT = 100
AGENTS = {
    "claude": (
        "claude -p {prompt} --permission-mode acceptEdits --allowedTools Bash"
        " --setting-sources project --no-session-persistence"
    ),
    "codex": (
        "codex exec --sandbox workspace-write -c sandbox_workspace_write.network_access=true"
        " --add-dir {work} --add-dir {cargo_home} {prompt}"
    ),
}
PLAN_DAYS = 30
END_DATE = "{{end_date}}"
RUST_DIRECTORY = "{{rust}}"
GIT_IDENTITY = {
    "GIT_AUTHOR_NAME": "Skill task",
    "GIT_AUTHOR_EMAIL": "skill-task@example.com",
    "GIT_COMMITTER_NAME": "Skill task",
    "GIT_COMMITTER_EMAIL": "skill-task@example.com",
}


class TaskError(Exception):
    """A task or a product that the runner cannot use."""


@dataclass(frozen=True)
class Edit:
    file: str
    find: str
    replace: str


@dataclass
class Task:
    skill: str
    directory: Path
    prompt: str
    flags: list[str]
    checks: list[dict]
    plant: list[Edit] = field(default_factory=list)
    plant_run: list[list[str]] = field(default_factory=list)
    solution: list[Edit] = field(default_factory=list)
    solution_run: list[list[str]] = field(default_factory=list)
    solution_answer: str = ""
    recorded: str | None = None


@dataclass(frozen=True)
class Session:
    skill: str
    agent: str
    arm: str
    number: int

    @property
    def name(self) -> str:
        return f"{self.skill}-{self.agent}-{self.arm}-{self.number}"


@dataclass(frozen=True)
class Setup:
    """Where the runner works and which CLI renders the products."""

    work: Path
    baukit: Path


def filled(text: str) -> str:
    """Fills the end date of a plan or flag, so a task works next year, and the crates' folder."""
    end = datetime.datetime.now(tz=datetime.UTC).date() + datetime.timedelta(days=PLAN_DAYS)
    return text.replace(END_DATE, end.isoformat()).replace(RUST_DIRECTORY, str(ROOT / "rust"))


def edits(entries: list[dict]) -> list[Edit]:
    return [Edit(entry["file"], entry["find"], entry["replace"]) for entry in entries]


def load_task(directory: Path) -> Task:
    spec = json.loads(filled((directory / TASK_FILE).read_text(encoding="utf-8")))
    solution = spec["solution"]
    return Task(
        skill=directory.name,
        directory=directory,
        prompt=spec["prompt"],
        flags=spec["flags"],
        checks=spec["checks"],
        plant=edits(spec.get("plant", [])),
        plant_run=spec.get("plant_run", []),
        solution=edits(solution.get("edits", [])),
        solution_run=solution.get("run", []),
        solution_answer=solution.get("answer", ""),
        recorded=spec.get("recorded"),
    )


def load_tasks(root: Path, only: list[str]) -> list[Task]:
    tasks = [load_task(path.parent) for path in sorted(root.glob(f"*/{TASK_FILE}"))]
    unknown = sorted(set(only) - {task.skill for task in tasks})
    if unknown:
        raise TaskError(f"no task for {', '.join(unknown)}")
    return [task for task in tasks if not only or task.skill in only]


def apply_edits(product: Path, changes: list[Edit]) -> None:
    for change in changes:
        path = product / change.file
        text = path.read_text(encoding="utf-8")
        if text.count(change.find) != 1:
            raise TaskError(f"{change.file} holds {change.find!r} {text.count(change.find)} times")
        path.write_text(text.replace(change.find, change.replace), encoding="utf-8")


def overlay(source: Path, product: Path) -> None:
    for path in sorted(source.rglob("*")):
        if path.is_file():
            target = product / path.relative_to(source)
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text(filled(path.read_text(encoding="utf-8")), encoding="utf-8")


def environment(setup: Setup, extra: dict[str, str] | None = None) -> dict[str, str]:
    return {
        **os.environ,
        **GIT_IDENTITY,
        "CARGO_TARGET_DIR": str(setup.work / "target"),
        "PATH": f"{setup.baukit.parent}{os.pathsep}{os.environ['PATH']}",
        "PYTHONDONTWRITEBYTECODE": "1",
        **(extra or {}),
    }


def execute(
    command: list[str], directory: Path, env: dict[str, str], timeout: int | None = None
) -> subprocess.CompletedProcess:
    """Runs a command that is looked up on the PATH of `env`, so `baukit` is the CLI under test."""
    executable = shutil.which(command[0], path=env["PATH"])
    if executable is None:
        raise TaskError(f"{command[0]} is not on PATH")
    return run_process(
        [executable, *command[1:]],
        cwd=directory,
        env=env,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=timeout,
    )


def must_run(command: list[str], directory: Path, env: dict[str, str]) -> None:
    result = execute(command, directory, env)
    if result.returncode:
        raise TaskError(f"{shlex.join(command)} exited {result.returncode}\n{tail(result)}")


def tail(result: subprocess.CompletedProcess) -> str:
    return ((result.stdout or "") + (result.stderr or ""))[-OUTPUT_TAIL:]


def commit(product: Path, message: str, env: dict[str, str]) -> None:
    must_run(["git", "add", "-A", "-f", "--", "."], product, env)
    without_background_work = ["git", "-c", "maintenance.auto=false"]
    must_run(
        [*without_background_work, "commit", "-q", "--no-verify", "--allow-empty", "-m", message],
        product,
        env,
    )


def render(task: Task, setup: Setup) -> Path:
    """A product with the task's capabilities, rendered once per set of flags."""
    key = "".join(task.flags).replace("--", "-").strip("-") or "empty"
    parent = setup.work / "renders" / key
    product = parent / PRODUCT
    if (product / ".git").is_dir():
        return product
    shutil.rmtree(parent, ignore_errors=True)
    parent.mkdir(parents=True)
    env = environment(setup)
    if task.flags:
        rust = str(ROOT / "rust")
        command = [str(setup.baukit), "new", PRODUCT, *task.flags]
        must_run([*command, "--dir", str(parent), "--baukit-path", rust], parent, env)
    else:
        product.mkdir()
    must_run(["git", "init", "-q", "-b", "main"], product, env)
    commit(product, "chore: render the product", env)
    return product


def remove_skill(product: Path, skill: str) -> None:
    for root in SKILL_ROOTS:
        shutil.rmtree(product / root / skill, ignore_errors=True)
    guide = product / "CLAUDE.md"
    if guide.is_file():
        lines = guide.read_text(encoding="utf-8").splitlines(keepends=True)
        guide.write_text("".join(line for line in lines if skill not in line), encoding="utf-8")


def install_skill(product: Path, skill: str) -> None:
    for root in SKILL_ROOTS:
        shutil.copytree(
            SKILLS / skill,
            product / root / skill,
            dirs_exist_ok=True,
            ignore=shutil.ignore_patterns("evals"),
        )


def prepare(task: Task, setup: Setup, name: str, arm: str) -> Path:
    """A fresh copy of the product with the task's problem in it.

    The products share one cargo build folder, and cargo rebuilds only sources newer than the last
    build. `shutil.copy` dates every file now, so no session gets the binary of an earlier one.
    """
    product = setup.work / "runs" / name / PRODUCT
    shutil.rmtree(product.parent, ignore_errors=True)
    shutil.copytree(render(task, setup), product, symlinks=True, copy_function=shutil.copy)
    if arm == "with":
        install_skill(product, task.skill)
    else:
        remove_skill(product, task.skill)
    env = environment(setup)
    commit(product, "chore: set up the agent files", env)
    overlay(task.directory / "plant", product)
    apply_edits(product, task.plant)
    commit(product, "feat: continue the product", env)
    for command in task.plant_run:
        must_run(command, product, env)
    must_run(["git", "tag", "task-start"], product, env)
    return product


def matches(patterns: list[str], text: str) -> list[str]:
    return [pattern for pattern in patterns if re.search(pattern, text, re.MULTILINE)]


def check_text(check: dict, texts: dict[str, str], label: str) -> list[str]:
    joined = "\n".join(texts.values())
    wanted = check.get("has", [])
    missing = [pattern for pattern in wanted if pattern not in matches(wanted, joined)]
    present = [
        f"{name} matches {pattern!r}"
        for name, text in texts.items()
        for pattern in matches(check.get("lacks", []), text)
    ]
    return [f"{label} has nothing for {pattern!r}" for pattern in missing] + present


def check_files(check: dict, product: Path) -> list[str]:
    paths = sorted(path for path in product.glob(check["files"]) if path.is_file())
    if not paths:
        return [f"no file matches {check['files']}"]
    texts = {str(path.relative_to(product)): path.read_text(encoding="utf-8") for path in paths}
    return check_text(check, texts, check["files"])


def check_kept(check: dict, product: Path) -> list[str]:
    command = ["git", "diff", "--quiet", "task-start", "--", *check["kept"]]
    changed = run_process(command, cwd=product).returncode
    return [f"changed or lost: {', '.join(check['kept'])}"] if changed else []


@contextmanager
def mutated(product: Path, changes: list[Edit]) -> Iterator[None]:
    before = {change.file: (product / change.file).read_bytes() for change in changes}
    try:
        apply_edits(product, changes)
        yield
    finally:
        for file, content in before.items():
            (product / file).write_bytes(content)


def check_run(check: dict, product: Path, setup: Setup, answer: str) -> list[str]:
    extra = dict(check.get("env", {}))
    if "from_answer" in check:
        found = re.search(check["from_answer"], answer)
        if found is None:
            return [f"the answer has nothing for {check['from_answer']!r}"]
        extra = {name: value.replace("{answer}", found.group(1)) for name, value in extra.items()}
    command, directory = check["run"], product / check.get("cwd", ".")
    env = environment(setup, extra)

    def attempt() -> subprocess.CompletedProcess:
        return execute(command, directory, env, CHECK_TIMEOUT_SECONDS)

    result = attempt()
    if result.returncode:
        return [f"{shlex.join(command)} exited {result.returncode}\n{tail(result)}"]
    if "mutate" not in check:
        return []
    with mutated(product, edits(check["mutate"])):
        caught = attempt().returncode != 0
    return [] if caught else [f"{shlex.join(command)} passes with the bug {check['mutate']}"]


def judge(task: Task, product: Path, setup: Setup, answer: str) -> list[str]:
    """What is wrong with the result. Empty when the task is solved."""
    failures = []
    for check in task.checks:
        try:
            if "files" in check:
                failures += check_files(check, product)
            elif "kept" in check:
                failures += check_kept(check, product)
            elif "run" in check:
                failures += check_run(check, product, setup, answer)
            elif "answer" in check:
                failures += check_text(check["answer"], {"the answer": answer}, "the answer")
            else:
                raise TaskError(f"{task.skill} has a check of an unknown kind: {check}")
        except (OSError, subprocess.TimeoutExpired) as error:
            failures.append(str(error))
        except TaskError as error:
            if "unknown kind" in str(error):
                raise
            failures.append(str(error))
    return failures


@contextmanager
def recorded_services(task: Task, product: Path) -> Iterator[str]:
    """Serves the recorded case of a triage task and yields the `baukit observe` flags."""
    if task.recorded is None:
        yield ""
        return
    case = skill_evals.load_case(SKILLS / task.recorded)
    payload = case.directory / "payload.json"
    if payload.is_file():
        shutil.copy(payload, product / "alert-payload.json")
    for source in case.runbooks:
        shutil.copytree(source, product / ".observe" / "runbooks", dirs_exist_ok=True)
    server = skill_evals.Recorded(case.responses)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    base = f"http://127.0.0.1:{server.server_address[1]}"
    try:
        yield " ".join(f"{flag}={base}" for flag in skill_evals.SERVICE_FLAGS)
    finally:
        server.shutdown()
        server.server_close()


def solve(task: Task, product: Path, setup: Setup) -> str:
    overlay(task.directory / "solution", product)
    apply_edits(product, task.solution)
    for command in task.solution_run:
        must_run(command, product, environment(setup))
    return task.solution_answer


def verify(tasks: list[Task], setup: Setup) -> int:
    failed = 0
    for task in tasks:
        problems = []
        try:
            untouched = prepare(task, setup, f"{task.skill}-untouched", "with")
            if not judge(task, untouched, setup, ""):
                problems.append("the checks pass without any work")
            product = prepare(task, setup, f"{task.skill}-reference", "with")
            answer = solve(task, product, setup)
            problems += judge(task, product, setup, answer)
        except TaskError as error:
            problems.append(str(error))
        failed += bool(problems)
        print(f"{'FAIL' if problems else 'ok  '} {task.skill}", flush=True)
        for problem in problems:
            print("  " + problem.replace("\n", "\n  "), flush=True)
    note(f"checked {len(tasks)} tasks")
    print(f"{len(tasks) - failed} of {len(tasks)} tasks fail untouched and pass when solved")
    return 1 if failed else 0


def agent_commands(values: list[str]) -> dict[str, list[str]]:
    commands = {}
    for value in values:
        name, separator, command = value.partition("=")
        template = command if separator else AGENTS.get(name)
        if template is None:
            raise TaskError(f"unknown agent {name}; use {', '.join(AGENTS)} or NAME=COMMAND")
        if "{prompt}" not in template:
            raise TaskError(f"the command of {name} has no {{prompt}}")
        commands[name] = shlex.split(template)
    return commands


def sessions(tasks: list[Task], agents: list[str], runs: int) -> list[Session]:
    return [
        Session(task.skill, agent, arm, number)
        for task in tasks
        for agent in agents
        for arm in ARMS
        for number in range(1, runs + 1)
    ]


def load_results(path: Path) -> list[dict]:
    if not path.is_file():
        return []
    return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines() if line]


def session_of(result: dict) -> Session:
    return Session(result["skill"], result["agent"], result["arm"], result["number"])


def run_session(
    task: Task, session: Session, command: list[str], setup: Setup, timeout: int
) -> dict:
    product = prepare(task, setup, session.name, session.arm)
    started = time.monotonic()
    with recorded_services(task, product) as observe_flags:
        prompt = task.prompt.replace("{observe_flags}", observe_flags)
        argv = fill_command(command, prompt, setup)
        try:
            result = execute(argv, product, environment(setup), timeout)
            answer = result.stdout
            failures = [f"the agent exited {result.returncode}"] if result.returncode else []
        except subprocess.TimeoutExpired:
            answer, failures = "", [f"the agent ran longer than {timeout} s"]
    seconds = round(time.monotonic() - started)
    (product.parent / "answer.md").write_text(answer, encoding="utf-8")
    failures += judge(task, product, setup, answer)
    return {**vars(session), "passed": not failures, "seconds": seconds, "failures": failures}


def fill_command(command: list[str], prompt: str, setup: Setup) -> list[str]:
    cargo_home = os.environ.get("CARGO_HOME", str(Path.home() / ".cargo"))
    values = {"{prompt}": prompt, "{work}": str(setup.work), "{cargo_home}": cargo_home}
    return [values.get(part, part) for part in command]


def rate(results: list[dict]) -> str:
    if not results:
        return "-"
    passed = sum(result["passed"] for result in results)
    return f"{passed}/{len(results)}"


def share(results: list[dict]) -> float:
    return sum(result["passed"] for result in results) / len(results)


def verdict(arms: dict[str, list[dict]]) -> str:
    if not all(arms.values()):
        return "incomplete"
    change = round(PERCENT * (share(arms["with"]) - share(arms["without"])))
    return f"{change:+d} points" if change else "no change"


def report(results: list[dict]) -> str:
    lines = [
        "| Skill | Agent | With the skill | Without | Difference |",
        "| --- | --- | --- | --- | --- |",
    ]
    for skill, agent in sorted({(result["skill"], result["agent"]) for result in results}):
        arms = {
            arm: [
                result
                for result in results
                if (result["skill"], result["agent"], result["arm"]) == (skill, agent, arm)
            ]
            for arm in ARMS
        }
        cells = [skill, agent, rate(arms["with"]), rate(arms["without"]), verdict(arms)]
        lines.append(f"| {' | '.join(cells)} |")
    return "\n".join(lines) + "\n"


def run(tasks: list[Task], setup: Setup, arguments: argparse.Namespace) -> int:
    commands = agent_commands(arguments.agent)
    results_file = setup.work / "results.jsonl"
    done = {session_of(result) for result in load_results(results_file)}
    planned = sessions(tasks, list(commands), arguments.runs)
    waiting = [session for session in planned if session not in done]
    print(f"{len(waiting)} agent sessions to run, {len(planned) - len(waiting)} already recorded")
    if not arguments.start:
        print("Each session costs money. Add --start to run them.")
        return 0
    by_skill = {task.skill: task for task in tasks}
    for session in waiting:
        command = commands[session.agent]
        result = run_session(by_skill[session.skill], session, command, setup, arguments.timeout)
        with results_file.open("a", encoding="utf-8") as output:
            output.write(json.dumps(result) + "\n")
        print(f"{'pass' if result['passed'] else 'fail'} {session.name}", flush=True)
    write_report(setup)
    return 0


def write_report(setup: Setup) -> None:
    text = report(load_results(setup.work / "results.jsonl"))
    (setup.work / "report.md").write_text(text, encoding="utf-8")
    print(text, end="")


def default_out() -> Path:
    """Outside the checkout: an agent also reads the `CLAUDE.md` and skills of parent folders."""
    cache = os.environ.get("XDG_CACHE_HOME") or Path.home() / ".cache"
    return Path(cache) / "baukit" / "skill-tasks"


def parse_arguments(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("action", choices=["verify", "run", "report"])
    parser.add_argument("--only", default="", help="skills, separated by commas")
    parser.add_argument("--agent", action="append", default=[], metavar="NAME[=COMMAND]")
    parser.add_argument("--runs", type=int, default=DEFAULT_RUNS)
    parser.add_argument("--timeout", type=int, default=DEFAULT_AGENT_TIMEOUT_SECONDS)
    parser.add_argument("--start", action="store_true", help="start the agent sessions")
    parser.add_argument("--out", type=Path, default=default_out())
    parser.add_argument("--baukit", type=Path, default=ROOT / "cli/target/debug/baukit")
    parser.add_argument("--tasks", type=Path, default=TASKS)
    arguments = parser.parse_args(argv)
    if arguments.action == "run" and not arguments.agent:
        parser.error("run needs --agent")
    return arguments


def main(argv: list[str]) -> int:
    arguments = parse_arguments(argv)
    setup = Setup(work=arguments.out.resolve(), baukit=arguments.baukit.resolve())
    setup.work.mkdir(parents=True, exist_ok=True)
    try:
        if arguments.action == "report":
            write_report(setup)
            return 0
        tasks = load_tasks(arguments.tasks, [name for name in arguments.only.split(",") if name])
        if not tasks:
            raise TaskError(f"no tasks in {arguments.tasks}")
        if arguments.action == "verify":
            return verify(tasks, setup)
        return run(tasks, setup, arguments)
    except TaskError as error:
        print(f"error: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
