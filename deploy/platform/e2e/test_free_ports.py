import runpy
import socket
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent.parent / "free_ports.py"


class FreePortsTest(unittest.TestCase):
    def setUp(self) -> None:
        self.module = runpy.run_path(str(SCRIPT))
        self.free_ports = self.module["free_ports"]

    def test_ports_differ_and_stay_below_the_ephemeral_ranges(self) -> None:
        ports = self.free_ports(50)
        self.assertEqual(len(set(ports)), 50)
        self.assertLess(max(ports), 32768)

    def test_a_port_in_use_is_left_out(self) -> None:
        is_free = self.module["is_free"]
        for family, host in ((socket.AF_INET, "127.0.0.1"), (socket.AF_INET6, "::1")):
            with self.subTest(host=host), socket.socket(family) as used:
                used.bind((host, 0))
                self.assertFalse(is_free(used.getsockname()[1]))
        self.assertTrue(is_free(self.free_ports(1)[0]))


if __name__ == "__main__":
    unittest.main()
