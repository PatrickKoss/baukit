#!/usr/bin/env python3

import importlib.util
import sys
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).parent))
SPEC = importlib.util.spec_from_file_location(
    "contract_breaking", Path(__file__).with_name("contract-breaking.py")
)
contract = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = contract
SPEC.loader.exec_module(contract)

DROPPED = (
    "error at released.json, in API GET /items removed the required property `items/name` "
    "from the response with the `200` status [response-required-property-removed]."
)
WAIVER = {
    "id": "response-required-property-removed",
    "operation": "GET /items",
    "reason": "no client reads name since the 0.4 web release",
    "date": "2026-12-11",
}


class VerdictTest(unittest.TestCase):
    def test_a_dropped_field_reports_and_passes_during_0x(self) -> None:
        lines, status = contract.verdict([DROPPED], {}, "0.3.0")
        self.assertEqual(status, 0)
        self.assertIn(f"breaking {DROPPED}", lines)

    def test_a_dropped_field_fails_once_the_product_is_live(self) -> None:
        lines, status = contract.verdict([DROPPED], {"release": {"live": True}}, "0.3.0")
        self.assertEqual(status, 1)
        self.assertIn("[release] live is set", lines[-1])

    def test_a_dropped_field_fails_from_1_0(self) -> None:
        _, status = contract.verdict([DROPPED], {}, "1.0.0")
        self.assertEqual(status, 1)

    def test_a_waiver_lets_a_live_product_pass(self) -> None:
        manifest = {"release": {"live": True}, "openapi": {"breaking_waivers": [WAIVER]}}
        lines, status = contract.verdict([DROPPED], manifest, "1.2.0")
        self.assertEqual(status, 0)
        self.assertTrue(lines[0].startswith("waived (2026-12-11: no client reads name"))

    def test_a_waiver_for_another_operation_does_not_cover_the_change(self) -> None:
        other = {**WAIVER, "operation": "GET /orders"}
        manifest = {"release": {"live": True}, "openapi": {"breaking_waivers": [other]}}
        _, status = contract.verdict([DROPPED], manifest, "0.3.0")
        self.assertEqual(status, 1)

    def test_a_waiver_without_reason_or_date_is_refused(self) -> None:
        for broken in ({**WAIVER, "reason": " "}, {**WAIVER, "date": "soon"}):
            with self.assertRaises(SystemExit):
                contract.waivers({"openapi": {"breaking_waivers": [broken]}})

    def test_no_changes_pass(self) -> None:
        self.assertEqual(contract.verdict([], {"release": {"live": True}}, "2.0.0")[1], 0)


class NamedSidesTest(unittest.TestCase):
    def test_both_sides_print_without_absolute_paths(self) -> None:
        released = Path("/tmp/work/released.json")
        line = (
            f"error at {released}, in API GET /items removed `name` "
            f"(working tree {contract.ROOT / 'backend/openapi.json'})"
        )
        named = contract.with_named_sides(line, released, "v1.2.0", "backend/openapi.json")
        self.assertEqual(
            named,
            "error at v1.2.0:backend/openapi.json, in API GET /items removed `name` "
            "(working tree backend/openapi.json)",
        )


if __name__ == "__main__":
    unittest.main()
