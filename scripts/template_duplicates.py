"""Fails on a code clone in the web and mobile code that the templates render.

Usage: template_duplicates.py BAUKIT JSCPD

A product's `ts-duplicates` step blames the product for every clone that a template brings. So this
renders products and runs their own `scripts/new-clones.py` against an empty commit, which makes
every clone a new one. The products build on the crates of this checkout, which crates.io may not
have yet.
"""

import sys
import tempfile
from pathlib import Path

from process_runner import run_process

CLIENTS = ("--backend", "--web", "--mobile")
FLAVORS = {
    "local": CLIENTS,
    "oidc": (*CLIENTS, "--auth", "oidc"),
    "clerk": (*CLIENTS, "--auth", "clerk"),
    "workos": (*CLIENTS, "--auth", "workos"),
    "pwa": ("--backend", "--mobile", "--pwa", "--auth", "oidc"),
}
LOCAL_CRATES = Path(__file__).resolve().parents[1] / "rust"
GIT = ("git", "-c", "user.name=gate", "-c", "user.email=gate@example.com")
EMPTY_COMMIT = (*GIT, "-c", "commit.gpgsign=false", "commit", "--quiet", "--allow-empty")


def render(baukit: str, parent: Path, flavor: str) -> Path:
    name = f"clones-{flavor}"
    command = [
        baukit,
        "new",
        name,
        *FLAVORS[flavor],
        "--quality",
        "strict",
        "--dir",
        str(parent),
        "--baukit-path",
        str(LOCAL_CRATES),
    ]
    result = run_process(command, capture_output=True, text=True)
    if result.returncode != 0:
        sys.exit(f"template-duplicates: {flavor} does not render\n{result.stdout}{result.stderr}")
    root = parent / name
    run_process([*GIT, "init", "--quiet"], cwd=root, check=True)
    run_process([*EMPTY_COMMIT, "--message", "empty"], cwd=root, check=True)
    return root


def has_clones(root: Path, flavor: str, jscpd: str) -> bool:
    command = [sys.executable, "scripts/new-clones.py", "HEAD", jscpd]
    if "--web" in FLAVORS[flavor]:
        command += ["--skip-isolated", "web|mobile"]
    return run_process(command, cwd=root).returncode != 0


def main() -> None:
    baukit, jscpd = (str(Path(argument).resolve()) for argument in sys.argv[1:])
    with tempfile.TemporaryDirectory(prefix="template-duplicates-") as directory:
        failed = [
            flavor
            for flavor in FLAVORS
            if has_clones(render(baukit, Path(directory), flavor), flavor, jscpd)
        ]
    if failed:
        sys.exit(
            f"template-duplicates: {', '.join(failed)} render clones. "
            "Move the shared template code into one file."
        )


if __name__ == "__main__":
    main()
