"""Print the Cargo features rust-tests.sh turns on, as CRATE/FEATURE joined by commas.

Cargo skips a test target without its `required-features`, and a module behind a feature, without a
message. So the run names every feature of the selected workspace crates except those in EXCLUDED.

Reads `cargo metadata --no-deps` from stdin. Arguments are the selectors of rust-tests.sh.
"""

import json
import sys

# The gate step `model-traces` runs the tests behind this feature. Others assert that it is off.
EXCLUDED = frozenset({"trace-validation"})


def selected_packages(selectors: list[str]) -> set[str] | None:
    """The names after `--package`, or None when the selectors take the whole workspace."""
    names = {
        name
        for flag, name in zip(selectors, selectors[1:])
        if flag in ("--package", "-p")
    }
    return names or None


def test_features(metadata: dict, selectors: list[str]) -> list[str]:
    selected = selected_packages(selectors)
    return sorted(
        f"{package['name']}/{feature}"
        for package in metadata["packages"]
        if selected is None or package["name"] in selected
        for feature in package["features"]
        if feature not in EXCLUDED
    )


if __name__ == "__main__":
    print(",".join(test_features(json.load(sys.stdin), sys.argv[1:])))
