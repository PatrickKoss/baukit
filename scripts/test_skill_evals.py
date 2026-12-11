import http.client
import importlib.util
import json
import sys
import threading
import unittest
import urllib.parse
from http import HTTPStatus
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent / "skill_evals.py"
SPEC = importlib.util.spec_from_file_location("skill_evals", SCRIPT)
evals = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = evals
SPEC.loader.exec_module(evals)

TRIAGE_SKILLS = (
    "baukit-alert-triage",
    "baukit-log-analysis",
    "baukit-metrics-analysis",
    "baukit-postmortem",
)


def case(**overrides):
    fields = {
        "directory": Path("."),
        "alert": "A",
        "cause": "c",
        "runbooks": [],
        "steps": [],
        "responses": [evals.Response("/api/v1/query", "up", {})],
        "must_name": ["destination=payments"],
        "must_not_name": ["ana@example.com"],
    }
    fields.update(overrides)
    return evals.Case(**fields)


class SkillEvalTests(unittest.TestCase):
    def test_picks_the_first_response_for_the_path_whose_text_is_in_the_query(self):
        responses = [
            evals.Response("/api/v1/query", "offset 1w", "last week"),
            evals.Response("/api/v1/query", "http_requests_total", "now"),
            evals.Response("/api/v2/alerts", "", "alerts"),
        ]
        self.assertEqual(evals.pick_response(responses, "/api/v1/query", "x offset 1w"), 0)
        self.assertEqual(evals.pick_response(responses, "/api/v1/query", "http_requests_total"), 1)
        self.assertEqual(evals.pick_response(responses, "/api/v2/alerts", ""), 2)
        self.assertIsNone(evals.pick_response(responses, "/loki/api/v1/query_range", "x"))

    def test_a_report_passes_only_with_the_cause_named_no_planted_data_and_all_responses_used(self):
        self.assertEqual(evals.problems(case(), "{destination=payments} 2", {0}), [])
        self.assertEqual(
            evals.problems(case(), "{destination=geocoder} 2", {0}),
            ["the report does not name 'destination=payments'"],
        )
        self.assertEqual(
            evals.problems(case(), "destination=payments ana@example.com", {0}),
            ["the report shows planted data 'ana@example.com'"],
        )
        self.assertEqual(
            evals.problems(case(), "destination=payments", set()),
            ["recorded response /api/v1/query containing 'up' was never requested"],
        )

    def test_the_server_answers_recorded_then_empty_then_not_found(self):
        server = evals.Recorded([evals.Response("/api/v1/query", "egress", {"recorded": True})])
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        port = server.server_address[1]

        def get(path, query=""):
            connection = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
            self.addCleanup(connection.close)
            connection.request("GET", f"{path}?{urllib.parse.urlencode({'query': query})}")
            response = connection.getresponse()
            if response.status != HTTPStatus.OK:
                raise LookupError(response.status)
            return json.load(response)

        self.assertEqual(get("/api/v1/query", "egress_circuit_state"), {"recorded": True})
        self.assertEqual(get("/api/v1/query", "up")["data"]["result"], [])
        self.assertEqual(get("/api/v2/alerts"), [])
        with self.assertRaises(LookupError):
            get("/api/traces/0123456789abcdef")
        self.assertEqual(server.served, {0})

    def test_every_triage_skill_has_a_case_that_loads(self):
        directories = evals.case_directories([evals.SKILLS])
        skills = {directory.parents[1].name for directory in directories}
        self.assertTrue(set(TRIAGE_SKILLS) <= skills, skills)
        for directory in directories:
            loaded = evals.load_case(directory)
            self.assertTrue(loaded.must_name, directory)
            self.assertTrue(loaded.cause, directory)
            for runbooks in loaded.runbooks:
                self.assertTrue(runbooks.is_dir(), runbooks)


if __name__ == "__main__":
    unittest.main()
