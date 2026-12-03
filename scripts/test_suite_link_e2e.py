import shutil
import tempfile
import unittest
from pathlib import Path

import suite_link_e2e as link

LIB = "use a;\npub mod platform;\nmod probe;\n"


class OverlayTest(unittest.TestCase):
    def setUp(self) -> None:
        root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, root)
        self.product = root / "shop"
        self.crate = self.product / "backend/crates/shop-bin"
        (self.crate / "src").mkdir(parents=True)
        (self.product / "backend/migrations").mkdir()
        (self.product / "backend/migrations/0020_platform.sql").touch()
        (self.crate / "src/lib.rs").write_text(LIB)
        (self.crate / "src/compose.rs").write_text("        routes(deps.api_state.clone()),\n")
        (self.crate / "Cargo.toml").write_text(
            'baukit-suite = { workspace = true, features = ["platform", "postgres"] }\n'
        )

    def test_overlay_mounts_the_suite_and_numbers_its_migrations(self) -> None:
        link.overlay(self.product)
        self.assertIn("mod suite;\n", (self.crate / "src/lib.rs").read_text())
        self.assertIn("crate::suite::router", (self.crate / "src/compose.rs").read_text())
        self.assertIn('"http"', (self.crate / "Cargo.toml").read_text())
        for name in ("suite.rs", "suite_peers.json", "suite_catalog.json"):
            self.assertTrue((self.crate / "src" / name).is_file(), name)
        suite = (self.crate / "src/suite.rs").read_text()
        for name in ("suite_peers.json", "suite_catalog.json"):
            self.assertIn(f'include_str!("{name}")', suite)
        migrations = sorted(file.name for file in (self.product / "backend/migrations").iterdir())
        self.assertEqual(
            migrations[:4],
            [
                "0020_platform.sql",
                "0021_suite.sql",
                "0022_suite_runtime.sql",
                "0023_suite_lock_order.sql",
            ],
        )
        self.assertEqual([name for name in migrations if "platform" in name], migrations[:1])

    def test_overlay_stops_when_the_template_moved(self) -> None:
        (self.crate / "src/compose.rs").write_text("routes(state)")
        with self.assertRaises(SystemExit) as stopped:
            link.overlay(self.product)
        self.assertIn("the template moved", str(stopped.exception))


if __name__ == "__main__":
    unittest.main()
