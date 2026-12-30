#!/usr/bin/env python3
"""Checks on an Android device that an open keyboard covers no field or button of a probe screen.

Usage: ANDROID_SERIAL=emulator-5554 expo_keyboard_probe.py [--artifacts DIR]

The app under examples/expo-device-conformance shows one probe screen per deep link. uiautomator
reports an element as visible even when the keyboard lies over it, so this compares the bounds of
each element with the keyboard's frame from `dumpsys window`. Every layout also runs without the
wrapper and has to fail there, which proves that the check notices a covered element.
"""

import argparse
import os
import re
import signal
import subprocess
import sys
import time
from collections.abc import Callable, Iterator
from contextlib import contextmanager
from dataclasses import dataclass, field
from pathlib import Path
from typing import NamedTuple, TypeVar
from xml.parsers import expat

from process_runner import run_process
from step_count import note

APP_ID = "dev.baukit.deviceconformance"
LINK = "baukit-conformance://keyboard"
LAYOUTS = ("page", "modal", "dialog", "middle")
GROWING_LAYOUTS = ("group", "list")
GROUP = ("field", "submit")
ROW = re.compile(r"row-\d+")
PAGE_FRAMES = ("frame", "scroll", "tab-bar", "panel", "field", "submit", "cancel")
SHORT_SCREEN = "1080x1920"
LARGE_FONT = "1.3"
DOUBLE_FONT = "2.0"
GESTURES = "com.android.internal.systemui.navbar.gestural"
BUTTONS = "com.android.internal.systemui.navbar.threebutton"
PORTRAIT = "0"
LANDSCAPE = "1"
APP_SECONDS = 120
STATE_SECONDS = 20
SETTLE_SECONDS = 0.7
SCROLL_ROUNDS = 6
KEY_BACK = "4"
KEY_ENTER = "66"
NEW_LINES = 3
TYPED_CHARACTER = "1"
SEARCH_ROUNDS = 12
NEXT_KEY_ACROSS = 0.92
NEXT_KEY_DOWN = 0.75

IME_SOURCE = re.compile(
    r"InsetsSource id=\S+ type=ime frame=\[(-?\d+),(-?\d+)\]\[(-?\d+),(-?\d+)\]"
    r"(?: visibleFrame=\S+)? visible=true"
)
BOUNDS = re.compile(r"\[(-?\d+),(-?\d+)\]\[(-?\d+),(-?\d+)\]")
DUMP = "/data/local/tmp/baukit-keyboard.xml"
KEYBOARD_STATE = re.compile(r"\b(?:mInputShown|mIsInputViewShown)=\w+")
IME_RECORD = re.compile(r"InsetsSource id=\S+ type=ime [^\n]*")
HARD_KEYBOARD_SETTING = "show_ime_with_hard_keyboard"
EVIDENCE = {
    "window": ("dumpsys", "window"),
    "input-method": ("dumpsys", "input_method"),
    "input-devices": ("dumpsys", "input"),
    "views": ("dumpsys", "activity", "top"),
    "hard-keyboard-setting": ("settings", "get", "secure", HARD_KEYBOARD_SETTING),
    "screen": ("cat", DUMP),
    "logcat": ("logcat", "-d", "-t", "2000"),
}
ANDROID_ADB = (
    Path(__file__).resolve().parents[1] / "templates/mobile/mobile/scripts/qa/android-adb.py"
)
SYSTEM_PACKAGE = "android"
SYSTEM_DIALOG_TITLE = "android:id/alertTitle"
FOCUSED_WINDOW = re.compile(r"mCurrentFocus=(.*)")
RED_PAGE_TITLE = f"{APP_ID}:id/catalyst_redbox_title"
SUBMITTED = re.compile(r"Submitted (\d+)")
BLOCKS_ABOVE = re.compile(r"Blocks above (\d+)")
PICTURE = "/data/local/tmp/baukit-keyboard.png"

T = TypeVar("T")


class ProbeError(Exception):
    """The device did not reach the state that a check needs."""


class UnsettledError(ProbeError):
    """The screen kept changing or never came."""


class RedPageError(Exception):
    """React Native shows its red error page instead of the app."""


class SystemDialogError(Exception):
    """A dialog of Android lies over the app, so no check can see it."""


class CoveredError(Exception):
    """The keyboard covers an element, or the element is off the screen."""


class Frame(NamedTuple):
    left: int
    top: int
    right: int
    bottom: int

    @property
    def center(self) -> tuple[int, int]:
        return (self.left + self.right) // 2, (self.top + self.bottom) // 2

    @property
    def height(self) -> int:
        return self.bottom - self.top


@dataclass(frozen=True)
class Screen:
    frames: dict[str, Frame]
    submits: int | None = None
    blocks: int | None = None
    focused: str | None = None
    typed: str = ""

    def frame(self, name: str) -> Frame:
        if name not in self.frames:
            raise CoveredError(f"{name} is not on the screen")
        return self.frames[name]

    def layout(self) -> dict[str, Frame]:
        return {name: self.frames[name] for name in PAGE_FRAMES if name in self.frames}

    def whole_rows(self) -> dict[str, Frame]:
        """The rows that no edge of the scroll view cuts off."""
        rows = {name: frame for name, frame in self.frames.items() if ROW.fullmatch(name)}
        full = max((frame.height for frame in rows.values()), default=0)
        return {name: frame for name, frame in rows.items() if frame.height == full}


def parse_screen(dump: str) -> Screen:
    nodes: list[dict[str, str]] = []
    parser = expat.ParserCreate()
    parser.StartElementHandler = lambda _tag, attributes: nodes.append(attributes)
    parser.Parse(dump, True)
    frames = {}
    submits = None
    blocks = None
    focused = None
    typed = ""
    for node in nodes:
        bounds = BOUNDS.fullmatch(node.get("bounds", ""))
        name = node.get("resource-id", "")
        if name == SYSTEM_DIALOG_TITLE and node.get("package") == SYSTEM_PACKAGE:
            raise SystemDialogError(f"Android shows a dialog over the app: {node.get('text', '')}")
        if name == RED_PAGE_TITLE:
            raise RedPageError(f"the app shows a red page: {node.get('text', '')[:300]}")
        if bounds and name:
            frames[name] = Frame(*map(int, bounds.groups()))
        if node.get("focused") == "true":
            focused = name
        if name == "field":
            typed = node.get("text", "")
        counted = SUBMITTED.fullmatch(node.get("text", ""))
        if counted:
            submits = int(counted.group(1))
        added = BLOCKS_ABOVE.fullmatch(node.get("text", ""))
        if added:
            blocks = int(added.group(1))
    return Screen(frames, submits, blocks, focused, typed)


def parse_keyboard(dump: str) -> Frame | None:
    for match in IME_SOURCE.finditer(dump):
        keyboard = Frame(*map(int, match.groups()))
        if keyboard.height > 0:
            return keyboard
    return None


def covered_elements(
    screen: Screen, keyboard: Frame, names: tuple[str, ...], full: int
) -> list[str]:
    """`full` is the height of a whole control; a smaller one is cut off by its scroll view."""
    problems = []
    for name in names:
        frame = screen.frames.get(name)
        if frame is None:
            problems.append(f"{name} is not on the screen")
        elif frame.bottom > keyboard.top:
            problems.append(f"{name} {tuple(frame)} lies under the keyboard at {keyboard.top}")
        elif frame.height < full:
            problems.append(f"{name} {tuple(frame)} is cut off, it is {full} high")
    return problems


def page_shift(before: Screen, after: Screen) -> str | None:
    """How far the page moved between two screens, or None when it stayed."""
    was, now = before.whole_rows(), after.whole_rows()
    if not was:
        raise ProbeError("no whole row is on the screen, so its place is unknown")
    for name, frame in was.items():
        if name in now:
            shift = now[name].top - frame.top
            return f"the page moved by {shift} px" if shift else None
    return f"the page moved, {', '.join(was)} left the screen"


@dataclass(frozen=True)
class Check:
    name: str
    problem: str | None


@dataclass
class Device:
    artifacts: Path | None = None
    dumps: int = field(default=0, init=False)

    def adb(self, *arguments: str) -> str:
        try:
            result = run_process(
                ["adb", *arguments],
                check=False,
                text=True,
                errors="replace",
                capture_output=True,
                timeout=60,
            )
        except subprocess.TimeoutExpired as error:
            raise ProbeError(f"adb {' '.join(arguments)} did not end in 60 s") from error
        if result.returncode != 0:
            raise ProbeError(f"adb {' '.join(arguments)}: {result.stderr.strip()}")
        return result.stdout

    def shell(self, *arguments: str) -> str:
        return self.adb("shell", *arguments).strip()

    def screen(self) -> Screen:
        try:
            return self.dump_screen()
        except SystemDialogError as dialog:
            self.close_system_dialog(dialog)
        return self.dump_screen()

    def close_system_dialog(self, dialog: SystemDialogError) -> None:
        """Closes an ANR dialog of another process. One about the app under test is a finding."""
        focus = FOCUSED_WINDOW.search(self.shell("dumpsys", "window", "displays"))
        window = focus.group(1).strip() if focus else "no focused window"
        if APP_ID in window:
            raise SystemDialogError(f"{dialog} ({window})") from dialog
        print(f"keyboard probe: {dialog} ({window}); waiting for an idle phone", file=sys.stderr)
        serial = os.environ["ANDROID_SERIAL"]
        idle = run_process(
            [sys.executable, str(ANDROID_ADB), "--wait-for-idle", "adb", serial], check=False
        )
        if idle.returncode != 0:
            raise SystemDialogError(f"{dialog} ({window}), and the phone stays busy") from dialog

    def dump_screen(self) -> Screen:
        dump = self.adb(
            "exec-out", f"rm -f {DUMP}; uiautomator dump {DUMP} >/dev/null 2>&1; cat {DUMP}"
        )
        if self.artifacts:
            self.dumps += 1
            (self.artifacts / f"keyboard-{self.dumps:03}.xml").write_text(dump, encoding="utf-8")
        try:
            return parse_screen(dump)
        except expat.ExpatError as error:
            raise ProbeError(f"uiautomator gave no screen: {dump[:200]!r}") from error

    def save_picture(self, name: str) -> None:
        if self.artifacts:
            self.shell("screencap", "-p", PICTURE)
            self.adb("pull", PICTURE, str(self.artifacts / f"{name}.png"))

    def save_evidence(self, name: str) -> None:
        """Files that tell why a check failed. A failing command leaves its error in the file."""
        if not self.artifacts:
            return
        try:
            self.save_picture(f"{name}-failed")
        except ProbeError as error:
            print(f"no screenshot of {name}: {error}", file=sys.stderr)
        for kind, command in EVIDENCE.items():
            try:
                text = self.shell(*command)
            except ProbeError as error:
                text = str(error)
            (self.artifacts / f"{name}-failed-{kind}.txt").write_text(text, encoding="utf-8")

    def keyboard_facts(self) -> str:
        """One line that tells a keyboard that stayed closed from one that this script misread."""
        records = set(IME_RECORD.findall(self.shell("dumpsys", "window")))
        states = KEYBOARD_STATE.findall(self.shell("dumpsys", "input_method"))
        setting = self.shell("settings", "get", "secure", HARD_KEYBOARD_SETTING)
        return f"{sorted(records)}, {states}, {HARD_KEYBOARD_SETTING}={setting}"

    def keyboard(self) -> Frame | None:
        return parse_keyboard(self.shell("dumpsys", "window"))

    def tap(self, frame: Frame) -> None:
        self.shell("input", "tap", *map(str, frame.center))

    def tap_next_key(self, keyboard: Frame) -> None:
        """Taps the action key at the lower right of the keyboard.

        `input keyevent 66` is a hardware Enter key, and React Native closes the keyboard on it.
        """
        x = keyboard.left + int((keyboard.right - keyboard.left) * NEXT_KEY_ACROSS)
        y = keyboard.top + int(keyboard.height * NEXT_KEY_DOWN)
        self.shell("input", "tap", str(x), str(y))

    def key(self, code: str) -> None:
        self.shell("input", "keyevent", code)

    def swipe(self, area: Frame, start: float, end: float) -> None:
        x = str(area.center[0])
        first = str(area.top + int(area.height * start))
        last = str(area.top + int(area.height * end))
        self.shell("input", "swipe", x, first, x, last, "300")

    def open_probe(self, layout: str, wrapped: bool) -> None:
        self.shell("am", "force-stop", APP_ID)
        link = f"{LINK}/{layout}/{'on' if wrapped else 'off'}"
        self.shell(
            "am", "start", "-W", "-a", "android.intent.action.VIEW", "-d", link, "-p", APP_ID
        )

    @contextmanager
    def setting(self, namespace: str, name: str, value: str) -> Iterator[None]:
        before = self.shell("settings", "get", namespace, name)
        self.shell("settings", "put", namespace, name, value)
        try:
            yield
        finally:
            if before == "null":
                self.shell("settings", "delete", namespace, name)
            else:
                self.shell("settings", "put", namespace, name, before)

    @contextmanager
    def short_screen(self) -> Iterator[None]:
        self.shell("wm", "size", SHORT_SCREEN)
        try:
            with self.setting("system", "font_scale", LARGE_FONT):
                yield
        finally:
            self.shell("wm", "size", "reset")

    def navigation(self) -> str | None:
        overlays = self.shell("cmd", "overlay", "list")
        return next((name for name in (GESTURES, BUTTONS) if f"[x] {name}" in overlays), None)

    def navigate_by(self, overlay: str) -> None:
        self.shell("cmd", "overlay", "enable-exclusive", "--category", overlay)
        if self.navigation() != overlay:
            raise ProbeError(f"the phone did not switch to {overlay}")

    @contextmanager
    def buttons_and_double_text(self) -> Iterator[None]:
        """The emulator starts with gesture navigation, so the other cases already cover that."""
        before = self.navigation()
        self.navigate_by(BUTTONS)
        try:
            with self.setting("system", "font_scale", DOUBLE_FONT):
                yield
        finally:
            if before:
                self.navigate_by(before)

    def rotate(self, rotation: str) -> None:
        self.shell("settings", "put", "system", "user_rotation", rotation)


def wait_for(what: str, read: Callable[[], T | None], seconds: float) -> T:
    ends = time.monotonic() + seconds
    while True:
        value = read()
        if value is not None:
            return value
        if time.monotonic() >= ends:
            raise ProbeError(f"timed out waiting for {what}")
        time.sleep(SETTLE_SECONDS)


@dataclass
class Probe:
    device: Device
    layout: str
    wrapped: bool
    case: str = ""

    @property
    def name(self) -> str:
        case = f"-{self.case}" if self.case else ""
        return f"{self.layout}{case}-{'with' if self.wrapped else 'without'}-wrapper"

    def save_picture(self, moment: str) -> None:
        self.device.save_picture(f"{self.name}-{moment}")

    def settled_screen(self, seconds: float = STATE_SECONDS) -> Screen:
        """The screen once two dumps in a row agree, so no animation or scroll is running."""
        last: list[Screen] = []

        def read() -> Screen | None:
            try:
                screen = self.device.screen()
            except ProbeError:
                return None
            settled = "scroll" in screen.frames and last[-1:] == [screen]
            last.append(screen)
            return screen if settled else None

        try:
            return wait_for(f"a settled {self.layout} screen", read, seconds)
        except ProbeError as error:
            raise UnsettledError(str(error)) from error

    def open_keyboard(self, frame: Frame) -> Frame:
        self.device.tap(frame)
        return self.current_keyboard()

    def current_keyboard(self) -> Frame:
        last: list[Frame | None] = []

        def read() -> Frame | None:
            keyboard = self.device.keyboard()
            settled = last[-1:] == [keyboard]
            last.append(keyboard)
            return keyboard if settled else None

        try:
            return wait_for("the open keyboard", read, STATE_SECONDS)
        except ProbeError as error:
            seen = "its frame kept changing" if any(last) else "it was never seen"
            raise ProbeError(f"{error}: {seen}; {self.device.keyboard_facts()}") from error

    def close_keyboard(self) -> None:
        self.device.key(KEY_BACK)
        wait_for(
            "the closed keyboard",
            lambda: True if self.device.keyboard() is None else None,
            STATE_SECONDS,
        )

    def scroll(self, screen: Screen, start: float, end: float, times: int) -> Screen:
        area = screen.frame("scroll")
        keyboard = self.device.keyboard()
        if keyboard:
            area = area._replace(bottom=min(area.bottom, keyboard.top))
        for _ in range(times):
            self.device.swipe(area, start, end)
        return self.settled_screen()

    def scroll_until_still(self, start: float, end: float) -> Screen:
        before = self.settled_screen()
        for _ in range(SCROLL_ROUNDS):
            after = self.scroll(before, start, end, times=3)
            if after == before:
                return after
            before = after
        raise ProbeError(f"the {self.layout} screen still scrolls after {SCROLL_ROUNDS} rounds")

    def scroll_to_end(self) -> Screen:
        return self.scroll_until_still(0.8, 0.2)

    def scroll_to_top(self) -> Screen:
        return self.scroll_until_still(0.2, 0.8)

    def report(self, moment: str, screen: Screen, keyboard: Frame) -> None:
        frames = {name: tuple(frame) for name, frame in screen.frames.items() if ":" not in name}
        print(f"{self.name} {moment}: keyboard {tuple(keyboard)}, {frames}")
        self.save_picture(moment)

    def submit_once(self, screen: Screen) -> None:
        before = screen.submits or 0
        self.device.tap(screen.frame("submit"))
        after = self.settled_screen().submits
        if after != before + 1:
            raise CoveredError(f"one tap on submit counted {after} instead of {before + 1}")

    def check_form(self, before: Screen, keyboard: Frame) -> None:
        """The focused field shows by itself; the buttons may need a scroll, then one tap."""
        full = before.frame("field").height
        focused = self.settled_screen()
        self.report("focused", focused, keyboard)
        problems = [
            f"{problem} after the focus"
            for problem in covered_elements(focused, keyboard, ("field",), full)
        ]
        end = self.scroll_to_end()
        self.report("scrolled", end, keyboard)
        names = ("field", "submit", "cancel") if self.layout == "dialog" else ("field", "submit")
        problems += [
            f"{problem} after scrolling" for problem in covered_elements(end, keyboard, names, full)
        ]
        if problems:
            raise CoveredError("; ".join(problems))
        self.submit_once(end)

    def check_same(self, before: Screen, after: Screen) -> None:
        if before.layout() != after.layout():
            raise CoveredError(f"the page changed: {before.layout()} became {after.layout()}")

    def run_bottom_form(self) -> None:
        self.settled_screen(APP_SECONDS)
        before = self.scroll_to_end()
        self.check_form(before, self.open_keyboard(before.frame("field")))
        self.close_keyboard()
        self.check_same(before, self.scroll_to_end())

    def run_rotation(self) -> None:
        self.settled_screen(APP_SECONDS)
        before = self.scroll_to_end()
        self.open_keyboard(before.frame("field"))
        self.device.rotate(LANDSCAPE)
        wait_for("the landscape page", self.landscape_screen, STATE_SECONDS)
        turned = self.settled_screen()
        if self.device.keyboard() is None:
            turned = self.scroll_to_end()
            self.open_keyboard(turned.frame("field"))
        self.check_form(before, self.current_keyboard())
        self.device.rotate(PORTRAIT)
        wait_for(
            "the portrait page",
            lambda: True if self.landscape_screen() is None else None,
            STATE_SECONDS,
        )
        self.settled_screen()
        if self.device.keyboard() is not None:
            self.close_keyboard()
        self.check_same(before, self.scroll_to_end())

    def landscape_screen(self) -> Screen | None:
        screen = self.device.screen()
        area = screen.frames.get("frame")
        return screen if area and area.right - area.left > area.height else None

    def run_middle_form(self) -> None:
        self.settled_screen(APP_SECONDS)
        top = self.scroll_to_top()
        full = top.frame("field").height
        scrolled = self.scroll(top, 0.55, 0.45, times=1)
        keyboard = self.open_keyboard(scrolled.frame("field"))
        focused = self.settled_screen()
        self.report("focused", focused, keyboard)
        problems = [
            f"{problem} after the focus"
            for problem in covered_elements(focused, keyboard, ("field",), full)
        ]
        self.device.tap_next_key(keyboard)
        following = self.settled_screen()
        if following.focused != "second":
            raise ProbeError(f"the next key moved the focus to {following.focused}, not to second")
        keyboard = self.current_keyboard()
        self.report("next-field", following, keyboard)
        problems += [
            f"{problem} after moving to the next field"
            for problem in covered_elements(following, keyboard, ("second",), full)
        ]
        if problems:
            raise CoveredError("; ".join(problems))
        self.close_keyboard()
        self.check_same(top, self.scroll_to_top())

    def add_lines(self, count: int) -> Screen:
        for _ in range(count):
            self.device.key(KEY_ENTER)
        return self.settled_screen()

    def add_block(self, before: Screen) -> Screen:
        self.device.tap(before.frame("add-above"))
        after = self.settled_screen()
        if after.blocks != (before.blocks or 0) + 1:
            raise ProbeError(f"the tap on add-above left {after.blocks} blocks above the rows")
        return after

    def expect_typed(self, screen: Screen, text: str) -> None:
        """A field off the screen has no text in the dump, so only a visible one can be read."""
        if "field" in screen.frames and screen.typed != text:
            raise ProbeError(f"the field holds {screen.typed!r} instead of {text!r}")

    def scroll_to_group(self) -> Screen:
        """The page opens with the group in view. A short screen needs small steps, so the group
        comes to rest at the lower end, where a keyboard opens."""
        screen = self.settled_screen(APP_SECONDS)
        for _ in range(SEARCH_ROUNDS):
            full = max((frame.height for frame in screen.whole_rows().values()), default=0)
            if all(
                name in screen.frames and screen.frames[name].height >= full - 1 for name in GROUP
            ):
                return screen
            screen = self.scroll(screen, 0.53, 0.47, times=1)
        raise ProbeError(f"the group of {self.layout} never came into view")

    def scroll_field_away(self, screen: Screen) -> Screen:
        after = self.scroll(screen, 0.2, 0.8, times=3)
        keyboard, field = self.current_keyboard(), after.frames.get("field")
        if field and field.top < keyboard.top:
            raise ProbeError(
                f"the scroll by hand left the field {tuple(field)} above {keyboard.top}"
            )
        return after

    def group_check(self, moment: str, screen: Screen, start: Screen, grown: int) -> Check:
        keyboard = self.current_keyboard()
        self.report(moment, screen, keyboard)
        problems = covered_elements(
            screen, keyboard, ("field",), start.frame("field").height + grown
        )
        problems += covered_elements(screen, keyboard, ("submit",), start.frame("submit").height)
        return Check(moment, "; ".join(problems) or None)

    def measure_growth(self) -> list[Check]:
        start = self.scroll_to_group()
        self.open_keyboard(start.frame("field"))
        checks = [self.group_check("focused", self.settled_screen(), start, grown=0)]

        typed = "\n" * NEW_LINES
        grown = self.add_lines(NEW_LINES)
        self.expect_typed(grown, typed)
        checks.append(self.group_check("grown", grown, start, grown=1))

        added = self.add_block(grown)
        checks.append(self.group_check("added-above", added, start, grown=1))

        by_hand = self.scroll_field_away(added)
        self.report("scrolled-by-hand", by_hand, self.current_keyboard())
        self.device.shell("input", "text", TYPED_CHARACTER)
        after = self.settled_screen()
        self.report("typed", after, self.current_keyboard())
        checks.append(Check("typed", page_shift(by_hand, after)))

        returned = self.add_lines(1)
        self.expect_typed(returned, f"{typed}{TYPED_CHARACTER}\n")
        checks.append(self.group_check("next-line", returned, start, grown=1))
        return checks

    def run_growing_form(self) -> None:
        checks = self.measure_growth()
        problems = [f"{check.name}: {check.problem}" for check in checks if check.problem]
        if problems:
            raise CoveredError("; ".join(problems))

    def run(self, rotation: bool = False) -> None:
        self.device.open_probe(self.layout, self.wrapped)
        if rotation:
            self.run_rotation()
        elif self.layout in GROWING_LAYOUTS:
            self.run_growing_form()
        elif self.layout == "middle":
            self.run_middle_form()
        else:
            self.run_bottom_form()


def expect_covered(probe: Probe) -> None:
    try:
        probe.run()
    except CoveredError as error:
        print(f"{probe.name} fails as it must: {error}")
        return
    raise ProbeError(f"{probe.name} passes, so this check proves nothing")


def expect_every_check_fails(probe: Probe) -> None:
    """One check that passes without the wrapper proves nothing, whatever the others show."""
    probe.device.open_probe(probe.layout, wrapped=False)
    checks = probe.measure_growth()
    for check in checks:
        print(f"{probe.name} {check.name}: {check.problem or 'passes'}")
    passing = [check.name for check in checks if check.problem is None]
    if passing:
        raise ProbeError(f"{', '.join(passing)} passes, so this check proves nothing")


def expect_uncovered(probe: Probe, rotation: bool = False) -> None:
    probe.run(rotation)
    print(f"{probe.name}: every field and button is above the keyboard")


def expect_uncovered_rotated(probe: Probe) -> None:
    expect_uncovered(probe, rotation=True)


@dataclass
class Results:
    """Runs every case, also after a failed one, so that one device session shows all problems.
    Only a screen that does not settle in a case and in its repeat stops the probe: every other
    case would wait its full time for the same reason. The case counts as failed whatever its
    repeat shows."""

    passed: int = 0
    failed: list[str] = field(default_factory=list)
    unsettled: str = ""

    def check(self, probe: Probe, case: Callable[[Probe], None]) -> None:
        if self.unsettled:
            self.fail(probe, f"not run, no screen settled in {self.unsettled} and its repeat")
            return
        try:
            case(probe)
        except (ProbeError, CoveredError) as error:
            self.fail(probe, str(error))
            self.leave_evidence(probe)
            if isinstance(error, UnsettledError) and self.repeat_is_unsettled(probe, case):
                self.unsettled = probe.name
        else:
            self.passed += 1

    def fail(self, probe: Probe, reason: str) -> None:
        print(f"FAILED {probe.name}: {reason}", file=sys.stderr)
        self.failed.append(probe.name)

    def leave_evidence(self, probe: Probe) -> None:
        probe.device.save_evidence(probe.name)
        probe.device.rotate(PORTRAIT)

    def repeat_is_unsettled(self, probe: Probe, case: Callable[[Probe], None]) -> bool:
        try:
            case(probe)
        except (ProbeError, CoveredError) as error:
            print(f"the repeat of {probe.name} failed too: {error}", file=sys.stderr)
            probe.device.rotate(PORTRAIT)
            return isinstance(error, UnsettledError)
        print(f"the repeat of {probe.name} passed, the case stays failed", file=sys.stderr)
        return False


def run_growing(device: Device, results: Results) -> None:
    results.check(Probe(device, "group", wrapped=False), expect_every_check_fails)
    for layout in GROWING_LAYOUTS:
        results.check(Probe(device, layout, wrapped=True), expect_uncovered)
    with device.buttons_and_double_text():
        results.check(
            Probe(device, "group", wrapped=True, case="buttons-double-text"), expect_uncovered
        )


def run_all(device: Device) -> Results:
    results = Results()
    with (
        device.setting("secure", HARD_KEYBOARD_SETTING, "1"),
        device.setting("system", "accelerometer_rotation", "0"),
        device.setting("system", "user_rotation", PORTRAIT),
    ):
        run_growing(device, results)
        for layout in LAYOUTS:
            results.check(Probe(device, layout, wrapped=False), expect_covered)
            results.check(Probe(device, layout, wrapped=True), expect_uncovered)
        for layout in ("page", "modal"):
            results.check(
                Probe(device, layout, wrapped=True, case="rotated"), expect_uncovered_rotated
            )
        with device.short_screen():
            results.check(Probe(device, "dialog", wrapped=True, case="short"), expect_uncovered)
    return results


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--artifacts", type=Path)
    device = Device(parser.parse_args().artifacts)
    signal.signal(signal.SIGTERM, lambda number, _frame: sys.exit(128 + number))
    try:
        results = run_all(device)
    except (ProbeError, RedPageError, SystemDialogError) as error:
        print(f"keyboard probe: {error}", file=sys.stderr)
        return 1
    note(f"checked {results.passed} keyboard layouts")
    if results.failed:
        print(f"keyboard probe: failed: {', '.join(results.failed)}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
