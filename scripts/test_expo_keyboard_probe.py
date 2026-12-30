import contextlib
import io
import os
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import expo_keyboard_probe as probe
from expo_keyboard_probe import (
    CoveredError,
    Frame,
    ProbeError,
    RedPageError,
    Screen,
    SystemDialogError,
    UnsettledError,
)

KEYBOARD = Frame(0, 1633, 1080, 2400)
FIELD_HEIGHT = 126

NAVIGATION_BAR = """
   InsetsSource id=6d30001 type=navigationBars frame=[0,2274][1080,2400] visible=true \
flags=INSETS_ROUNDED_CORNER sideHint=BOTTOM boundingRects=null
"""
API_36_OPEN = f"""{NAVIGATION_BAR}
   InsetsSource id=3 type=ime frame=[0,1633][1080,2400] visibleFrame=[0,1633][1080,2400] \
visible=true flags= sideHint=BOTTOM boundingRects=null
"""
API_36_CLOSED = f"""{NAVIGATION_BAR}
   InsetsSource id=3 type=ime frame=[0,0][0,0] visibleFrame=[0,2400][1080,2400] \
visible=false flags= sideHint=NONE boundingRects=null
"""
API_36_NEVER_OPENED = f"""{NAVIGATION_BAR}
   InsetsSource id=3 type=ime frame=[0,0][0,0] visible=false flags= sideHint=NONE \
boundingRects=null
"""


def dump(**frames: str) -> str:
    nodes = "".join(
        f'<node resource-id="{name}" text="" bounds="{bounds}"/>' for name, bounds in frames.items()
    )
    return f'<?xml version="1.0"?><hierarchy>{nodes}'


class ParsingTest(unittest.TestCase):
    def test_reads_element_bounds_and_the_submit_count(self) -> None:
        xml = dump(field="[0,1571][1080,1697]") + '<node text="Submitted 2" bounds="[0,0][1,1]"/>'

        screen = probe.parse_screen(xml + "</hierarchy>")

        self.assertEqual(screen, Screen({"field": Frame(0, 1571, 1080, 1697)}, 2))

    def test_reads_which_field_has_the_focus(self) -> None:
        xml = (
            '<hierarchy><node resource-id="field" focused="false" bounds="[0,0][1,1]"/>'
            '<node resource-id="second" focused="true" bounds="[0,1][1,2]"/></hierarchy>'
        )

        self.assertEqual(probe.parse_screen(xml).focused, "second")

    def test_reads_only_a_keyboard_that_is_visible(self) -> None:
        self.assertEqual(probe.parse_keyboard(API_36_OPEN), KEYBOARD)
        self.assertIsNone(probe.parse_keyboard(API_36_CLOSED))
        self.assertIsNone(probe.parse_keyboard(API_36_NEVER_OPENED))


class RedPageTest(unittest.TestCase):
    def test_a_red_page_stops_the_check_at_the_first_dump(self) -> None:
        page = (
            '<hierarchy><node resource-id="dev.baukit.deviceconformance:id/catalyst_redbox_title" '
            'text="Unable to load script" bounds="[0,0][1,1]"/></hierarchy>'
        )
        run = probe.Probe(probe.Device(), "page", wrapped=False)
        with (
            mock.patch.object(probe.Device, "adb", return_value=page) as adb,
            self.assertRaisesRegex(RedPageError, "Unable to load script"),
        ):
            run.settled_screen()

        self.assertEqual(adb.call_count, 1)


class SystemDialogTest(unittest.TestCase):
    ADB = """#!/bin/sh
echo "$*" >> "$DEVICE/calls"
case "$*" in
  *uiautomator*)
    if [ -e "$DEVICE/dialog" ]; then
      echo '<hierarchy><node package="android" resource-id="android:id/alertTitle"
        text="System UI is not responding" bounds="[0,0][1,1]"/></hierarchy>'
    else
      echo '<hierarchy><node resource-id="scroll" bounds="[0,0][9,9]"/></hierarchy>'
    fi ;;
  *'pidof com.android.systemui') echo 321 ;;
  *'dumpsys window displays')
    if [ -e "$DEVICE/dialog" ]; then
      echo "  mCurrentFocus=Window{1 u0 $(cat "$DEVICE/dialog")}"
    else
      echo '  mCurrentFocus=Window{1 u0 app}'
    fi ;;
  *'dumpsys activity service '*) echo 'SERVICE com.android.systemui/.keyguard.KeyguardService 1' ;;
  *CLOSE_SYSTEM_DIALOGS) [ -e "$DEVICE/stays" ] || rm -f "$DEVICE/dialog" ;;
esac
"""

    def setUp(self) -> None:
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.device = Path(folder.name)
        adb = self.device / "adb"
        adb.write_text(self.ADB, encoding="utf-8")
        adb.chmod(0o755)
        environment = mock.patch.dict(
            os.environ,
            {
                "PATH": f"{self.device}:{os.environ['PATH']}",
                "DEVICE": str(self.device),
                "ANDROID_SERIAL": "emulator-5554",
                "BAUKIT_QA_POLL_SECONDS": "0.01",
                "BAUKIT_QA_IDLE_TIMEOUT_SECONDS": "0.5",
            },
        )
        environment.start()
        self.addCleanup(environment.stop)

    def show_dialog(self, window: str) -> None:
        (self.device / "dialog").write_text(window, encoding="utf-8")

    def closes(self) -> int:
        return (self.device / "calls").read_text(encoding="utf-8").count("CLOSE_SYSTEM_DIALOGS")

    def test_a_dialog_of_the_system_is_named_and_closed_and_the_check_goes_on(self) -> None:
        self.show_dialog("Application Not Responding: com.android.systemui")
        errors = io.StringIO()

        with contextlib.redirect_stderr(errors):
            screen = probe.Probe(probe.Device(), "page", wrapped=True).settled_screen()

        self.assertIn("scroll", screen.frames)
        self.assertEqual(self.closes(), 1)
        self.assertIn("System UI is not responding", errors.getvalue())

    def test_a_dialog_that_stays_ends_the_whole_probe_and_is_the_cause(self) -> None:
        (self.device / "stays").touch()
        for kind in ("Not Responding", "Error"):
            window = f"Application {kind}: com.android.systemui"
            with self.subTest(window):
                self.show_dialog(window)
                results = probe.Results()
                run = probe.Probe(probe.Device(), "page", wrapped=True)
                with (
                    contextlib.redirect_stderr(io.StringIO()),
                    self.assertRaisesRegex(SystemDialogError, "System UI is not responding"),
                ):
                    results.check(run, lambda case: case.settled_screen())

    def test_a_dialog_about_the_app_under_test_is_never_closed(self) -> None:
        self.show_dialog(f"Application Not Responding: {probe.APP_ID}")

        with (
            contextlib.redirect_stderr(io.StringIO()),
            self.assertRaisesRegex(SystemDialogError, probe.APP_ID),
        ):
            probe.Probe(probe.Device(), "page", wrapped=True).settled_screen()

        self.assertEqual(self.closes(), 0)


class CoveredTest(unittest.TestCase):
    def covered(self, top: int, bottom: int) -> list[str]:
        screen = Screen({"field": Frame(0, top, 1080, bottom)})
        return probe.covered_elements(screen, KEYBOARD, ("field",), FIELD_HEIGHT)

    def test_an_element_that_ends_at_the_keyboard_is_free(self) -> None:
        self.assertEqual(self.covered(KEYBOARD.top - FIELD_HEIGHT, KEYBOARD.top), [])

    def test_an_element_that_reaches_under_the_keyboard_is_covered(self) -> None:
        self.assertIn("under the keyboard at 1633", self.covered(1571, 1697)[0])

    def test_an_element_that_its_scroll_view_cuts_off_is_covered(self) -> None:
        self.assertIn("cut off", self.covered(KEYBOARD.top - 40, KEYBOARD.top)[0])

    def test_every_covered_element_is_named(self) -> None:
        screen = Screen({"field": Frame(0, 1571, 1080, 1697)})
        names = ("field", "submit")

        problems = probe.covered_elements(screen, KEYBOARD, names, FIELD_HEIGHT)

        self.assertEqual(len(problems), 2)
        self.assertEqual(problems[1], "submit is not on the screen")


class NextKeyTest(unittest.TestCase):
    def test_taps_the_action_key_of_the_keyboard(self) -> None:
        action_key = Frame(921, 2118, 1068, 2243)
        with mock.patch.object(probe.Device, "adb", return_value="") as adb:
            probe.Device().tap_next_key(Frame(0, 1517, 1080, 2400))

        x, y = map(int, adb.call_args.args[-2:])
        self.assertTrue(action_key.left < x < action_key.right)
        self.assertTrue(action_key.top < y < action_key.bottom)


class KeyboardTimeoutTest(unittest.TestCase):
    def failure(self, windows: list[str]) -> str:
        dumps = iter(windows)

        def adb(_device: probe.Device, *arguments: str) -> str:
            if arguments[-1] == "window":
                return next(dumps, windows[-1])
            return "mInputShown=true" if arguments[-1] == "input_method" else "0"

        with (
            mock.patch.object(probe.Device, "adb", adb),
            mock.patch.object(probe, "STATE_SECONDS", 0),
            self.assertRaises(ProbeError) as raised,
        ):
            probe.Probe(probe.Device(), "page", wrapped=True).current_keyboard()
        return str(raised.exception)

    def test_names_a_keyboard_that_stayed_closed_and_the_facts(self) -> None:
        message = self.failure([API_36_CLOSED])

        self.assertIn("never seen", message)
        self.assertIn("visible=false", message)
        self.assertIn("mInputShown=true", message)
        self.assertIn("show_ime_with_hard_keyboard=0", message)

    def test_names_a_keyboard_that_did_not_settle(self) -> None:
        self.assertIn("kept changing", self.failure([API_36_OPEN]))


class ResultsTest(unittest.TestCase):
    def test_a_failed_case_leaves_evidence_and_the_next_case_still_runs(self) -> None:
        results = probe.Results()
        with (
            tempfile.TemporaryDirectory() as folder,
            mock.patch.object(probe.Device, "adb", return_value="facts"),
            contextlib.redirect_stderr(io.StringIO()),
        ):
            device = probe.Device(Path(folder))
            failing = mock.Mock(side_effect=ProbeError("timed out"))
            results.check(probe.Probe(device, "page", wrapped=True), failing)
            results.check(probe.Probe(device, "modal", wrapped=True), mock.Mock())
            evidence = Path(folder) / "page-with-wrapper-failed-window.txt"
            self.assertEqual(evidence.read_text(encoding="utf-8"), "facts")

        self.assertEqual(results.failed, ["page-with-wrapper"])
        self.assertEqual(results.passed, 1)


class UnsettledScreenTest(unittest.TestCase):
    """The probe app opens on a device that has no adb, with a clock that only `sleep` moves."""

    def run_all(self, run) -> tuple[probe.Results, list[str], str]:
        started: list[str] = []

        def start(case: probe.Probe, rotation: bool = False) -> None:
            started.append(case.name)
            run(case, len(started))

        errors = io.StringIO()
        with (
            mock.patch.object(probe.Device, "adb", return_value="null"),
            mock.patch.object(probe.Device, "navigate_by"),
            mock.patch.object(probe.Probe, "run", start),
            mock.patch.object(probe, "expect_every_check_fails", probe.expect_covered),
            contextlib.redirect_stdout(io.StringIO()),
            contextlib.redirect_stderr(errors),
        ):
            return probe.run_all(probe.Device()), started, errors.getvalue()

    @staticmethod
    def green(case: probe.Probe) -> None:
        if not case.wrapped:
            raise CoveredError("field lies under the keyboard")

    def test_a_green_run_checks_every_case_once(self) -> None:
        results, started, _ = self.run_all(lambda case, _count: self.green(case))
        self.assertEqual((results.passed, results.failed), (16, []))
        self.assertEqual(len(set(started)), 16)

    def test_a_screen_that_never_settles_stops_the_probe_after_one_repeat(self) -> None:
        def unsettled(case: probe.Probe, _count: int) -> None:
            raise UnsettledError("timed out waiting for a settled group screen")

        results, started, errors = self.run_all(unsettled)
        self.assertEqual(started, ["group-without-wrapper"] * 2)
        self.assertEqual(results.passed, 0)
        self.assertEqual(len(results.failed), 16)
        for name in results.failed:
            self.assertIn(f"FAILED {name}: ", errors)
        self.assertIn("FAILED dialog-short-with-wrapper: not run", errors)

    def test_a_repeat_that_settles_leaves_the_case_failed_and_the_probe_goes_on(self) -> None:
        third = 3

        def once(case: probe.Probe, count: int) -> None:
            if count == third:
                raise UnsettledError("timed out waiting for a settled list screen")
            self.green(case)

        results, started, _ = self.run_all(once)
        self.assertEqual(results.failed, [started[2]])
        self.assertEqual(started[2], started[3])
        self.assertEqual((results.passed, len(started)), (15, 17))

    def test_a_screen_that_keeps_changing_counts_as_unsettled(self) -> None:
        now = [0.0]

        def sleep(seconds: float) -> None:
            now[0] += seconds

        def screen(_device: probe.Device) -> Screen:
            return Screen({"scroll": Frame(0, 0, 1080, int(now[0] * 10))})

        with (
            mock.patch.object(probe.time, "monotonic", lambda: now[0]),
            mock.patch.object(probe.time, "sleep", sleep),
            mock.patch.object(probe.Device, "screen", screen),
            self.assertRaises(UnsettledError),
        ):
            probe.Probe(probe.Device(), "page", wrapped=True).settled_screen()


class ControlRunTest(unittest.TestCase):
    def expect_covered(self, outcome: Exception | None) -> None:
        run = probe.Probe(probe.Device(), "page", wrapped=False)
        with (
            mock.patch.object(probe.Probe, "run", side_effect=outcome),
            contextlib.redirect_stdout(io.StringIO()),
        ):
            probe.expect_covered(run)

    def test_accepts_only_a_covered_element(self) -> None:
        self.expect_covered(CoveredError("field"))
        with self.assertRaisesRegex(ProbeError, "proves nothing"):
            self.expect_covered(None)
        with self.assertRaisesRegex(ProbeError, "timed out"):
            self.expect_covered(ProbeError("timed out"))


ROW_HEIGHT = 126
LINE_HEIGHT = 50
SCROLL_TOP = 126
SCREEN_BOTTOM = 2085
ROWS = 16
BLOCK_HEIGHT = 252


class FakePhone:
    """A page of rows, a growing field and its button, with the behavior that a test gives it."""

    def __init__(self, follows: bool, jumps_to_cursor: bool) -> None:
        self.follows, self.jumps_to_cursor = follows, jumps_to_cursor
        self.offset = self.blocks = 0
        self.takes_taps_above = True
        self.typed = ""
        self.is_open = False

    @property
    def bottom(self) -> int:
        return KEYBOARD.top if self.is_open and self.follows else SCREEN_BOTTOM

    def spans(self) -> dict[str, tuple[int, int]]:
        top = SCROLL_TOP + self.blocks * BLOCK_HEIGHT - self.offset
        spans = {}
        heights = {f"row-{row}": ROW_HEIGHT for row in range(ROWS)}
        heights["field"] = ROW_HEIGHT + LINE_HEIGHT * self.typed.count("\n")
        heights["submit"] = ROW_HEIGHT
        for name, height in heights.items():
            spans[name] = (top, top + height)
            top += height
        return spans

    def show(self, name: str) -> None:
        self.offset += max(0, self.spans()[name][1] - self.bottom)

    def screen(self) -> Screen:
        frames = {
            name: Frame(0, max(top, SCROLL_TOP), 1080, min(bottom, self.bottom))
            for name, (top, bottom) in self.spans().items()
            if bottom > SCROLL_TOP and top < self.bottom
        }
        frames["scroll"] = Frame(0, SCROLL_TOP, 1080, self.bottom)
        frames["add-above"] = Frame(0, 0, 1080, SCROLL_TOP)
        typed = self.typed if "field" in frames else ""
        return Screen(frames, blocks=self.blocks, typed=typed)

    def keyboard(self) -> Frame | None:
        return KEYBOARD if self.is_open else None

    def tap(self, frame: Frame) -> None:
        if frame.top == 0:
            self.blocks += self.takes_taps_above
        else:
            self.is_open = True
        if self.follows:
            self.show("submit")

    def swipe(self, area: Frame, start: float, end: float) -> None:
        self.offset = max(0, self.offset + int(area.height * (start - end)))

    def key(self, _code: str) -> None:
        self.typed += "\n"
        self.show("submit" if self.follows else "field")

    def shell(self, *arguments: str) -> str:
        if arguments[:2] == ("input", "text"):
            self.typed += arguments[2].upper()
            if self.jumps_to_cursor:
                self.show("field")
        return ""


class GrowthTest(unittest.TestCase):
    def measure(self, phone: FakePhone) -> dict[str, str | None]:
        device = probe.Device()
        names = ("screen", "keyboard", "tap", "swipe", "key", "shell")
        with (
            mock.patch.multiple(device, **{name: getattr(phone, name) for name in names}),
            mock.patch.object(probe.time, "sleep"),
            contextlib.redirect_stdout(io.StringIO()),
        ):
            checks = probe.Probe(device, "group", wrapped=True).measure_growth()
        return {check.name: check.problem for check in checks}

    def test_a_page_that_follows_passes_every_check(self) -> None:
        problems = self.measure(FakePhone(follows=True, jumps_to_cursor=False))

        self.assertEqual(
            problems,
            dict.fromkeys(("focused", "grown", "added-above", "typed", "next-line")),
        )

    def test_a_page_without_the_wrapper_fails_every_check_with_numbers(self) -> None:
        problems = self.measure(FakePhone(follows=False, jumps_to_cursor=True))

        self.assertNotIn(None, problems.values())
        self.assertIn("under the keyboard at 1633", problems["grown"] or "")
        self.assertRegex(problems["typed"] or "", r"moved by -\d+ px")

    def test_only_the_jump_to_the_cursor_fails_the_check_after_a_scroll_by_hand(self) -> None:
        problems = self.measure(FakePhone(follows=True, jumps_to_cursor=True))

        self.assertEqual([name for name, problem in problems.items() if problem], ["typed"])

    def test_a_tap_that_adds_no_block_stops_the_probe(self) -> None:
        phone = FakePhone(follows=True, jumps_to_cursor=False)
        phone.takes_taps_above = False

        with self.assertRaisesRegex(ProbeError, "add-above left 0 blocks"):
            self.measure(phone)

    def test_a_control_run_fails_when_one_check_passes(self) -> None:
        checks = [probe.Check("focused", "covered"), probe.Check("typed", None)]
        run = probe.Probe(probe.Device(), "group", wrapped=False)
        with (
            mock.patch.object(probe.Device, "adb", return_value=""),
            mock.patch.object(probe.Probe, "measure_growth", return_value=checks),
            contextlib.redirect_stdout(io.StringIO()),
            self.assertRaisesRegex(ProbeError, "typed passes, so this check proves nothing"),
        ):
            probe.expect_every_check_fails(run)


class DeviceSettingsTest(unittest.TestCase):
    def test_the_button_bar_goes_back_to_gestures_and_must_show_up(self) -> None:
        enabled = [probe.GESTURES]
        works = True

        def adb(_device: probe.Device, *arguments: str) -> str:
            if "enable-exclusive" in arguments and works:
                enabled[:] = [arguments[-1]]
            return f"[x] {enabled[0]}\n" if "overlay" in arguments else ""

        with mock.patch.object(probe.Device, "adb", adb):
            with probe.Device(Path()).buttons_and_double_text():
                self.assertEqual(enabled, [probe.BUTTONS])
            self.assertEqual(enabled, [probe.GESTURES])
            works = False
            with (
                self.assertRaisesRegex(ProbeError, "did not switch"),
                probe.Device(Path()).buttons_and_double_text(),
            ):
                self.fail("the case ran with the wrong navigation")

    def test_a_failed_check_puts_the_screen_size_and_the_font_back(self) -> None:
        calls: list[str] = []

        def adb(_device: probe.Device, *arguments: str) -> str:
            calls.append(" ".join(arguments))
            return "null\n" if "get" in arguments else ""

        with (
            mock.patch.object(probe.Device, "adb", adb),
            self.assertRaises(CoveredError),
            probe.Device(Path()).short_screen(),
        ):
            raise CoveredError("field")

        self.assertEqual(
            calls[-2:], ["shell settings delete system font_scale", "shell wm size reset"]
        )


if __name__ == "__main__":
    unittest.main()
