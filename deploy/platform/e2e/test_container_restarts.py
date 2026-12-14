import json
import unittest

import container_restarts


def pod(restarts=0, exit_code=None, uid="uid-0"):
    status = {"name": "sentinel", "restartCount": restarts, "lastState": {}}
    if exit_code is not None:
        status["lastState"] = {"terminated": {"exitCode": exit_code}}
    return {
        "kind": "Pod",
        "metadata": {"name": "redis-0", "uid": uid},
        "status": {"containerStatuses": [status]},
    }


def probe_kill(count=1, container="sentinel"):
    return {
        "kind": "Event",
        "reason": "Killing",
        "message": f"Container {container} failed liveness probe, will be restarted",
        "involvedObject": {"uid": "uid-0", "fieldPath": f"spec.containers{{{container}}}"},
        "count": count,
    }


class ContainerRestartsTest(unittest.TestCase):
    def compare(self, before, after):
        return container_restarts.judge(
            *(container_restarts.read_snapshot(json.dumps({"items": i})) for i in (before, after))
        )

    def test_a_starved_health_check_passes_and_is_named(self):
        failures, starved = self.compare([pod()], [pod(1, 0), probe_kill()])
        self.assertEqual(failures, [])
        self.assertEqual(len(starved), 1)
        self.assertIn("redis-0/sentinel", starved[0])

    def test_nothing_restarted(self):
        snapshot = [pod(1, 0), probe_kill()]
        self.assertEqual(self.compare(snapshot, snapshot), ([], []))

    def test_every_other_restart_fails(self):
        cases = {
            "a crash": ([pod()], [pod(1, 139)]),
            "a clean exit nobody asked for": ([pod()], [pod(1, 0)]),
            "a container that hangs": ([pod()], [pod(1, 137), probe_kill()]),
            "a crash beside a probe kill": ([pod()], [pod(2, 0), probe_kill()]),
            "a crash after an earlier probe kill": (
                [pod(1, 0), probe_kill()],
                [pod(2, 0), probe_kill()],
            ),
            "a probe kill of another container": (
                [pod()],
                [pod(1, 0), probe_kill(container="redis")],
            ),
            "a new pod": ([pod()], [pod(uid="uid-1")]),
        }
        for name, (before, after) in cases.items():
            with self.subTest(name):
                failures, starved = self.compare(before, after)
                self.assertEqual((len(failures), starved), (1, []))


if __name__ == "__main__":
    unittest.main()
