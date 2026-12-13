from __future__ import annotations

import contextlib
import io
import tempfile
import unittest
from pathlib import Path

import check_flux_depends

API_VERSIONS = {
    "Kustomization": "kustomize.toolkit.fluxcd.io/v1",
    "HelmRelease": "helm.toolkit.fluxcd.io/v2",
}


def flux(name: str, *depends_on: str, kind: str = "Kustomization", namespace: str = "flux") -> str:
    entries = "".join(f"    - {{{entry}}}\n" for entry in depends_on)
    return (
        f"apiVersion: {API_VERSIONS[kind]}\nkind: {kind}\n"
        f"metadata:\n  name: {name}\n  namespace: {namespace}\n"
        f"spec:\n  interval: 10m\n" + (f"  dependsOn:\n{entries}" if entries else "")
    )


class CheckFluxDependsTest(unittest.TestCase):
    def check(self, *files: list[str]) -> tuple[int, str]:
        with tempfile.TemporaryDirectory() as work:
            paths = []
            for number, documents in enumerate(files):
                path = Path(work) / f"{number}.yaml"
                path.write_text("---\n".join(documents))
                paths.append(str(path))
            errors = io.StringIO()
            with contextlib.redirect_stderr(errors):
                status = check_flux_depends.main(paths)
        return status, errors.getvalue()

    def test_a_shared_dependency_in_another_file_passes(self) -> None:
        status, errors = self.check(
            [flux("apps", "name: db", "name: base"), flux("db", "name: base")], [flux("base")]
        )
        self.assertEqual((status, errors), (0, ""))

    def test_a_missing_target_fails(self) -> None:
        status, errors = self.check([flux("apps", "name: databse"), flux("database")])
        self.assertEqual(status, 1)
        self.assertIn("flux/apps depends on Kustomization flux/databse", errors)

    def test_an_entry_names_its_own_namespace_unless_it_sets_one(self) -> None:
        base = flux("base", namespace="platform")
        self.assertEqual(self.check([flux("apps", "name: base"), base])[0], 1)
        self.assertEqual(
            self.check([flux("apps", "name: base, namespace: platform"), base])[0], 0
        )

    def test_a_release_does_not_satisfy_a_kustomization(self) -> None:
        status, errors = self.check([flux("apps", "name: db"), flux("db", kind="HelmRelease")])
        self.assertEqual(status, 1)
        self.assertIn("Kustomization flux/db, which nothing declares", errors)

    def test_a_cycle_fails_and_names_its_members_once(self) -> None:
        status, errors = self.check(
            [
                flux("start", "name: a"),
                flux("a", "name: b"),
                flux("b", "name: c"),
                flux("c", "name: a"),
            ]
        )
        self.assertEqual(status, 1)
        self.assertEqual(errors.count("cycle"), 1)
        for member in ("flux/a -> ", "flux/b -> ", "flux/c -> "):
            self.assertIn(member, errors)
        self.assertNotIn("flux/start", errors)

    def test_an_object_that_depends_on_itself_fails(self) -> None:
        status, errors = self.check([flux("db", "name: db", kind="HelmRelease")])
        self.assertEqual(status, 1)
        self.assertIn("HelmRelease flux/db -> HelmRelease flux/db", errors)


if __name__ == "__main__":
    unittest.main()
