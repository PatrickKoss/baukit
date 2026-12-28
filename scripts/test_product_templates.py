from __future__ import annotations

import unittest

from product_templates import BACKEND_PRODUCT, FULL_PRODUCT, TemplateError, render


class ProductTemplateTest(unittest.TestCase):
    def test_a_product_gets_the_branch_of_its_components(self) -> None:
        template = (
            "{% if context.web and context.mobile %}both{% elif context.web %}web"
            "{% else %}{% if not context.mobile %}neither{% endif %}{% endif %}\n"
        )
        self.assertEqual(render(template, FULL_PRODUCT), "both\n")
        self.assertEqual(render(template, {**FULL_PRODUCT, "mobile": False}), "web\n")
        self.assertEqual(render(template, BACKEND_PRODUCT), "neither\n")

    def test_expressions_and_raw_text(self) -> None:
        template = (
            '{{ context.app_name }} {{ "a" if context.web else ("b" if context.pwa else "-") }}'
        )
        self.assertEqual(render(template, FULL_PRODUCT), "product a")
        self.assertEqual(render(template, BACKEND_PRODUCT), "product -")
        raw = "{% raw %}${{ github.ref }} {% if x %}{% endraw %}"
        self.assertEqual(render(raw, BACKEND_PRODUCT), "${{ github.ref }} {% if x %}")

    def test_what_it_cannot_render_is_an_error_in_every_branch(self) -> None:
        for template, message in (
            ("{% if context.web %}{{ context.unknown }}{% endif %}", "context.unknown"),
            ("{% if context.backend or context.unknown %}{% endif %}", "context.unknown"),
            ("{{ context.app_name | upper }}", "unsupported expression"),
            ("{% for port in context.ports %}{% endfor %}", "unsupported template syntax"),
            ("{% if context.web %}", "no endif"),
            ("{% endif %}", "no open if"),
        ):
            with self.subTest(template), self.assertRaisesRegex(TemplateError, message):
                render(template, BACKEND_PRODUCT)


if __name__ == "__main__":
    unittest.main()
