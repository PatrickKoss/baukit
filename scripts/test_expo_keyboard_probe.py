import contextlib
import io
import unittest
from pathlib import Path
from unittest import mock

import expo_keyboard_probe as probe
from expo_keyboard_probe import CoveredError, Frame, ProbeError, RedPageError, Screen

KEYBOARD = Frame(0, 1633, 1080, 2400)
FIELD_HEIGHT = 126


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

    def test_reads_only_a_keyboard_that_is_visible(self) -> None:
        source = "InsetsSource id=3 type=ime frame=[0,1633][1080,2400] visible={} flags=[]"

        self.assertEqual(probe.parse_keyboard(source.format("true")), KEYBOARD)
        self.assertIsNone(probe.parse_keyboard(source.format("false")))
        self.assertIsNone(probe.parse_keyboard(source.replace("ime", "navigationBars")))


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


class CoveredTest(unittest.TestCase):
    def check(self, top: int, bottom: int) -> None:
        screen = Screen({"field": Frame(0, top, 1080, bottom)})
        probe.check_uncovered(screen, KEYBOARD, ("field",), FIELD_HEIGHT)

    def test_an_element_that_ends_at_the_keyboard_is_free(self) -> None:
        self.check(KEYBOARD.top - FIELD_HEIGHT, KEYBOARD.top)

    def test_an_element_that_reaches_under_the_keyboard_is_covered(self) -> None:
        with self.assertRaisesRegex(CoveredError, "under the keyboard at 1633"):
            self.check(1571, 1697)

    def test_an_element_that_its_scroll_view_cuts_off_is_covered(self) -> None:
        with self.assertRaisesRegex(CoveredError, "cut off"):
            self.check(KEYBOARD.top - 40, KEYBOARD.top)

    def test_an_element_that_is_missing_is_covered(self) -> None:
        with self.assertRaisesRegex(CoveredError, "submit is not on the screen"):
            probe.check_uncovered(Screen({}), KEYBOARD, ("submit",), FIELD_HEIGHT)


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


class DeviceSettingsTest(unittest.TestCase):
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
