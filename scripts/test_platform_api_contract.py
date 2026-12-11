from __future__ import annotations

import importlib.util
import json
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def load_generator():
    spec = importlib.util.spec_from_file_location(
        "platform_api_generate", ROOT / "fixtures" / "platform-api" / "generate.py"
    )
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


generate = load_generator()

DOCUMENT = {
    "paths": {
        "/platform/v1/credits/{suiteSubject}": {
            "get": {
                "responses": {
                    "200": {
                        "content": {
                            "application/json": {
                                "schema": {"$ref": "#/components/schemas/Balance"}
                            }
                        }
                    }
                }
            }
        },
        "/internal/items": {"get": {"responses": {}}},
    },
    "components": {
        "schemas": {
            "Balance": {
                "type": "object",
                "required": ["available", "wallet"],
                "additionalProperties": False,
                "properties": {
                    "available": {"type": "integer", "minimum": 0},
                    "wallet": {"$ref": "#/components/schemas/Wallet"},
                },
            },
            "Wallet": {"type": ["string", "null"], "enum": ["personal", "family", None]},
            "Unused": {"type": "string"},
        }
    },
}


def recorded(body: object) -> dict:
    return {
        "responses": {
            "balance": {
                "status": 200,
                "method": "GET",
                "path": "/platform/v1/credits/{suiteSubject}",
                "body": body,
            },
            "token": {"status": 200, "body": {"anything": True}},
        }
    }


class RecordedBodiesTest(unittest.TestCase):
    def test_a_body_that_fits_the_route_schema_passes(self) -> None:
        errors = generate.recorded_errors(DOCUMENT, recorded({"available": 3, "wallet": None}))
        self.assertEqual(errors, [])

    def test_a_body_the_hub_would_not_send_fails(self) -> None:
        errors = generate.recorded_errors(
            DOCUMENT, recorded({"available": -1, "wallet": "shared", "extra": 1})
        )
        self.assertEqual(
            errors,
            [
                "balance.available: -1 is below 0",
                "balance.wallet: \"shared\" is not one of ['personal', 'family', None]",
                "balance: unexpected property extra",
            ],
        )

    def test_a_missing_field_fails(self) -> None:
        errors = generate.recorded_errors(DOCUMENT, recorded({"available": 3}))
        self.assertEqual(errors, ["balance: missing required wallet"])

    def test_a_status_the_route_does_not_document_fails(self) -> None:
        entries = recorded({"available": 3, "wallet": None})
        entries["responses"]["balance"]["status"] = 418
        errors = generate.recorded_errors(DOCUMENT, entries)
        self.assertEqual(errors, ["balance: GET /platform/v1/credits/{suiteSubject} has no 418"])


class CutTest(unittest.TestCase):
    def test_keeps_platform_paths_and_the_schemas_they_reach(self) -> None:
        exported = {"openapi": "3.1.0", "info": {"version": "1"}, **DOCUMENT}
        source = {"repository": "hub", "path": "openapi.json", "commit": "c", "sha256": "s"}
        document = generate.cut(exported, source)
        self.assertEqual(list(document["paths"]), ["/platform/v1/credits/{suiteSubject}"])
        self.assertEqual(sorted(document["components"]["schemas"]), ["Balance", "Wallet"])
        self.assertEqual(generate.pin_errors(document, source), [])

    def test_a_cut_from_another_commit_fails_the_pin(self) -> None:
        document = {"info": {"x-source": {"commit": "old", "sha256": "s"}}}
        errors = generate.pin_errors(document, {"commit": "new", "sha256": "s"})
        self.assertEqual(len(errors), 1)
        self.assertIn("records commit old", errors[0])

    def test_the_committed_cut_matches_the_registry_pin(self) -> None:
        document = json.loads(generate.SPEC.read_text(encoding="utf-8"))
        self.assertEqual(generate.pin_errors(document, generate.pin()), [])


if __name__ == "__main__":
    unittest.main()
