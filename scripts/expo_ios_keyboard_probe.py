#!/usr/bin/env python3
"""Checks what the iOS probe page recorded while a Maestro flow used its growing field.

Usage: expo_ios_keyboard_probe.py RESULT_FILE <on|off>

The page writes a sample whenever a position on it changes. `on` expects the field and its button
above the keyboard, `off` runs without the wrapper and has to fail these checks. Only `typed` may
pass there: iOS leaves a page where it is when a person types, so that check proves that the wrapper
adds no jump. All numbers are printed in points, also when the checks pass, because the Simulator
only runs on a hosted Mac.
"""

import json
import sys
from collections.abc import Callable
from dataclasses import dataclass
from pathlib import Path
from typing import NamedTuple

SAMPLE_MARKER = "BAUKIT_KEYBOARD_SAMPLE "
NEW_LINES = 3
ROUNDING = 1.0
PASSES_WITHOUT_WRAPPER = "typed"


class ProbeError(Exception):
    """The run measured nothing that a check could use."""


class Span(NamedTuple):
    top: float
    bottom: float

    def __str__(self) -> str:
        return f"{self.top:.1f} to {self.bottom:.1f}"


@dataclass(frozen=True)
class Sample:
    ms: int
    lines: int
    characters: int
    blocks: int
    drags: int
    offset: float
    keyboard_top: float | None
    field: Span
    submit: Span
    first_row: Span

    def __str__(self) -> str:
        keyboard = "closed" if self.keyboard_top is None else f"at {self.keyboard_top:.1f}"
        return (
            f"keyboard {keyboard}, field {self.field}, submit {self.submit}, "
            f"first row at {self.first_row.top:.1f}, scroll offset {self.offset:.1f}"
        )


class Step(NamedTuple):
    name: str
    lines: int
    characters: int
    blocks: int
    is_dragged: bool

    def matches(self, sample: Sample) -> bool:
        return (
            sample.keyboard_top is not None
            and (sample.lines, sample.characters, sample.blocks) == self[1:4]
            and (sample.drags > 0) == self.is_dragged
        )


STEPS = (
    Step("focused", 0, 0, 0, is_dragged=False),
    Step("grown", NEW_LINES, 0, 0, is_dragged=False),
    Step("added-above", NEW_LINES, 0, 1, is_dragged=False),
    Step("scrolled-by-hand", NEW_LINES, 0, 1, is_dragged=True),
    Step("typed", NEW_LINES, 1, 1, is_dragged=True),
    Step("next-line", NEW_LINES + 1, 1, 1, is_dragged=True),
)


@dataclass(frozen=True)
class Check:
    name: str
    problem: str | None


def parse_samples(text: str) -> list[Sample]:
    samples = []
    for line in text.splitlines():
        if not line.startswith(SAMPLE_MARKER):
            continue
        raw = json.loads(line.removeprefix(SAMPLE_MARKER))
        if not raw["field"] or not raw["submit"] or not raw["firstRow"]:
            continue
        samples.append(
            Sample(
                *(raw[key] for key in ("ms", "lines", "characters", "blocks", "drags", "offset")),
                keyboard_top=raw["keyboardTop"],
                field=Span(*raw["field"]),
                submit=Span(*raw["submit"]),
                first_row=Span(*raw["firstRow"]),
            )
        )
    return samples


def samples_by_step(samples: list[Sample]) -> dict[str, list[Sample]]:
    found = {step.name: [sample for sample in samples if step.matches(sample)] for step in STEPS}
    missing = [name for name, seen in found.items() if not seen]
    if missing:
        last = f"the last of {len(samples)} samples: {samples[-1]}" if samples else "no sample"
        raise ProbeError(f"nothing was recorded for {', '.join(missing)}; {last}")
    return found


def keyboard_top(sample: Sample) -> float:
    if sample.keyboard_top is None:
        raise ProbeError(f"the keyboard is closed: {sample}")
    return sample.keyboard_top


def covered(sample: Sample) -> str | None:
    top = keyboard_top(sample)
    problems = [
        f"{name} {span} lies {span.bottom - top:.1f} pt under the keyboard at {top:.1f}"
        for name, span in (("field", sample.field), ("submit", sample.submit))
        if span.bottom > top + ROUNDING
    ]
    return "; ".join(problems) or None


def movement(by_hand: Sample, typed: list[Sample]) -> str | None:
    """The page may not even jump away and come back, so every sample counts."""
    reads: tuple[tuple[str, Callable[[Sample], float]], ...] = (
        ("scroll offset", lambda sample: sample.offset),
        ("first row", lambda sample: sample.first_row.top),
    )
    problems = []
    for name, read in reads:
        start, values = read(by_hand), [read(sample) for sample in typed]
        farthest = max(values, key=lambda value: abs(value - start))
        if abs(farthest - start) > ROUNDING:
            problems.append(
                f"{name} went from {start:.1f} to {farthest:.1f} and ended at {values[-1]:.1f}"
            )
    return "; ".join(problems) or None


def measure(samples: list[Sample]) -> list[Check]:
    steps = samples_by_step(samples)
    settled = {name: seen[-1] for name, seen in steps.items()}
    for name, seen in steps.items():
        print(f"  {name}: {seen[-1]}; last change after {seen[-1].ms - seen[0].ms} ms")

    height = {name: sample.field.bottom - sample.field.top for name, sample in settled.items()}
    for before, after in (("focused", "grown"), ("typed", "next-line")):
        if height[after] <= height[before] + ROUNDING:
            raise ProbeError(
                f"the field did not grow from {before} ({height[before]:.1f} pt) "
                f"to {after} ({height[after]:.1f} pt)"
            )
    by_hand = settled["scrolled-by-hand"]
    if by_hand.field.top < keyboard_top(by_hand):
        raise ProbeError(f"the scroll by hand left the field in the visible part: {by_hand}")

    return [
        *(Check(name, covered(settled[name])) for name in ("focused", "grown", "added-above")),
        Check("typed", movement(by_hand, steps["typed"])),
        Check("next-line", covered(settled["next-line"])),
    ]


def judge(checks: list[Check], is_wrapped: bool) -> list[str]:
    if is_wrapped:
        return [f"{check.name}: {check.problem}" for check in checks if check.problem]
    return [
        f"{check.name} passes without the wrapper, so this check proves nothing"
        for check in checks
        if check.problem is None and check.name != PASSES_WITHOUT_WRAPPER
    ]


def main(arguments: list[str]) -> int:
    match arguments:
        case [result, ("on" | "off") as mode]:
            pass
        case _:
            print(__doc__, file=sys.stderr)
            return 2
    print(f"iOS keyboard group {mode}:")
    try:
        checks = measure(parse_samples(Path(result).read_text(encoding="utf-8")))
    except ProbeError as error:
        print(f"iOS keyboard group {mode}: {error}", file=sys.stderr)
        return 1
    for check in checks:
        print(f"  {check.name}: {check.problem or 'ok'}")
    problems = judge(checks, is_wrapped=mode == "on")
    for problem in problems:
        print(f"iOS keyboard group {mode}: {problem}", file=sys.stderr)
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
