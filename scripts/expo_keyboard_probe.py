#!/usr/bin/env python3
"""Checks on an Android device that an open keyboard covers no field or button of a probe screen.

Usage: ANDROID_SERIAL=emulator-5554 expo_keyboard_probe.py [--artifacts DIR]

The app under examples/expo-device-conformance shows one probe screen per deep link. uiautomator
reports an element as visible even when the keyboard lies over it, so this compares the bounds of
each element with the keyboard's frame from `dumpsys window`. Every layout also runs without the
wrapper and has to fail there, which proves that the check notices a covered element.
"""

import argparse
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
PAGE_FRAMES = ("frame", "scroll", "tab-bar", "panel", "field", "submit", "cancel")
SHORT_SCREEN = "1080x1920"
LARGE_FONT = "1.3"
PORTRAIT = "0"
LANDSCAPE = "1"
APP_SECONDS = 120
STATE_SECONDS = 20
SETTLE_SECONDS = 0.7
KEY_BACK = "4"
KEY_ENTER = "66"

IME_SOURCE = re.compile(
    r"InsetsSource [^}\n]*type=ime frame=\[(-?\d+), ?(-?\d+)\]\[(-?\d+), ?(-?\d+)\] visible=true"
)
BOUNDS = re.compile(r"\[(-?\d+),(-?\d+)\]\[(-?\d+),(-?\d+)\]")
RED_PAGE_TITLE = f"{APP_ID}:id/catalyst_redbox_title"
SUBMITTED = re.compile(r"Submitted (\d+)")
DUMP = "/data/local/tmp/baukit-keyboard.xml"
PICTURE = "/data/local/tmp/baukit-keyboard.png"

T = TypeVar("T")


class ProbeError(Exception):
    """The device did not reach the state that a check needs."""


class RedPageError(Exception):
    """React Native shows its red error page instead of the app."""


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

    def frame(self, name: str) -> Frame:
        if name not in self.frames:
            raise CoveredError(f"{name} is not on the screen")
        return self.frames[name]

    def layout(self) -> dict[str, Frame]:
        return {name: self.frames[name] for name in PAGE_FRAMES if name in self.frames}


def parse_screen(dump: str) -> Screen:
    nodes: list[dict[str, str]] = []
    parser = expat.ParserCreate()
    parser.StartElementHandler = lambda _tag, attributes: nodes.append(attributes)
    parser.Parse(dump, True)
    frames = {}
    submits = None
    for node in nodes:
        bounds = BOUNDS.fullmatch(node.get("bounds", ""))
        name = node.get("resource-id", "")
        if name == RED_PAGE_TITLE:
            raise RedPageError(f"the app shows a red page: {node.get('text', '')[:300]}")
        if bounds and name:
            frames[name] = Frame(*map(int, bounds.groups()))
        counted = SUBMITTED.fullmatch(node.get("text", ""))
        if counted:
            submits = int(counted.group(1))
    return Screen(frames, submits)


def parse_keyboard(dump: str) -> Frame | None:
    for match in IME_SOURCE.finditer(dump):
        keyboard = Frame(*map(int, match.groups()))
        if keyboard.height > 0:
            return keyboard
    return None


def check_uncovered(screen: Screen, keyboard: Frame, names: tuple[str, ...], full: int) -> None:
    """`full` is the height of a whole control; a smaller one is cut off by its scroll view."""
    for name in names:
        frame = screen.frame(name)
        if frame.bottom > keyboard.top:
            raise CoveredError(f"{name} {tuple(frame)} lies under the keyboard at {keyboard.top}")
        if frame.height < full:
            raise CoveredError(f"{name} {tuple(frame)} is cut off, it is {full} high")


@dataclass
class Device:
    artifacts: Path | None = None
    dumps: int = field(default=0, init=False)

    def adb(self, *arguments: str) -> str:
        result = run_process(
            ["adb", *arguments], check=False, text=True, capture_output=True, timeout=60
        )
        if result.returncode != 0:
            raise ProbeError(f"adb {' '.join(arguments)}: {result.stderr.strip()}")
        return result.stdout

    def shell(self, *arguments: str) -> str:
        return self.adb("shell", *arguments).strip()

    def screen(self) -> Screen:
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

    def keyboard(self) -> Frame | None:
        return parse_keyboard(self.shell("dumpsys", "window"))

    def tap(self, frame: Frame) -> None:
        self.shell("input", "tap", *map(str, frame.center))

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

    def save_picture(self, moment: str) -> None:
        wrapper = "with" if self.wrapped else "without"
        case = f"-{self.case}" if self.case else ""
        self.device.save_picture(f"{self.layout}{case}-{wrapper}-wrapper-{moment}")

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

        return wait_for(f"a settled {self.layout} screen", read, seconds)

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

        return wait_for("the open keyboard", read, STATE_SECONDS)

    def close_keyboard(self) -> None:
        self.device.key(KEY_BACK)
        wait_for(
            "the closed keyboard",
            lambda: True if self.device.keyboard() is None else None,
            STATE_SECONDS,
        )

    def scroll(self, start: float, end: float, times: int = 3) -> Screen:
        screen = self.settled_screen()
        area = screen.frame("scroll")
        keyboard = self.device.keyboard()
        if keyboard:
            area = area._replace(bottom=min(area.bottom, keyboard.top))
        for _ in range(times):
            self.device.swipe(area, start, end)
        return self.settled_screen()

    def scroll_to_end(self) -> Screen:
        return self.scroll(0.8, 0.2)

    def scroll_to_top(self) -> Screen:
        return self.scroll(0.2, 0.8)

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
        self.save_picture("focused")
        check_uncovered(focused, keyboard, ("field",), full)
        end = self.scroll_to_end()
        self.save_picture("scrolled")
        check_uncovered(end, keyboard, ("field", "submit"), full)
        if self.layout == "dialog":
            check_uncovered(end, keyboard, ("cancel",), full)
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
        full = self.field_height()
        scrolled = self.scroll(0.55, 0.45, times=1)
        keyboard = self.open_keyboard(scrolled.frame("field"))
        focused = self.settled_screen()
        self.save_picture("focused")
        check_uncovered(focused, keyboard, ("field",), full)
        self.device.key(KEY_ENTER)
        following = self.settled_screen()
        self.save_picture("next-field")
        check_uncovered(following, self.current_keyboard(), ("second",), full)
        self.close_keyboard()
        self.check_same(top, self.scroll_to_top())

    def field_height(self) -> int:
        return self.settled_screen().frame("field").height

    def run(self, rotation: bool = False) -> None:
        self.device.open_probe(self.layout, self.wrapped)
        if rotation:
            self.run_rotation()
        elif self.layout == "middle":
            self.run_middle_form()
        else:
            self.run_bottom_form()


def expect_covered(probe: Probe) -> None:
    try:
        probe.run()
    except CoveredError as error:
        print(f"{probe.layout} without the wrapper fails as it must: {error}")
        return
    raise ProbeError(f"{probe.layout} passes without the wrapper, so this check proves nothing")


def run_all(device: Device) -> int:
    checks = 0
    with (
        device.setting("system", "accelerometer_rotation", "0"),
        device.setting("system", "user_rotation", PORTRAIT),
    ):
        for layout in LAYOUTS:
            expect_covered(Probe(device, layout, wrapped=False))
            Probe(device, layout, wrapped=True).run()
            print(f"{layout} with the wrapper: every field and button is above the keyboard")
            checks += 1
        for layout in ("page", "modal"):
            Probe(device, layout, wrapped=True, case="rotated").run(rotation=True)
            print(f"{layout} after a rotation: every field and button is above the keyboard")
            checks += 1
        with device.short_screen():
            Probe(device, "dialog", wrapped=True, case="short").run()
            print("dialog on a short screen with large text: every button is above the keyboard")
            checks += 1
    return checks


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--artifacts", type=Path)
    device = Device(parser.parse_args().artifacts)
    signal.signal(signal.SIGTERM, lambda number, _frame: sys.exit(128 + number))
    try:
        checks = run_all(device)
    except (ProbeError, RedPageError, CoveredError, subprocess.TimeoutExpired) as error:
        print(f"keyboard probe: {error}", file=sys.stderr)
        return 1
    note(f"checked {checks} keyboard layouts")
    return 0


if __name__ == "__main__":
    sys.exit(main())
