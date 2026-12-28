"""Renders a template as the CLI does for a product, for tests that run or parse the result.

It covers the part of the template language that the scripts and workflows use: `if` with `elif` and
`else`, `raw`, and expressions of `context` values. Everything else is an error.
"""

from __future__ import annotations

import ast
import re
from collections.abc import Iterator, Mapping
from dataclasses import dataclass

TAG = re.compile(r"(\{% raw %\}.*?\{% endraw %\}|\{%.*?%\}|\{\{.*?\}\}|\{#.*?#\})", re.DOTALL)
STATEMENT = re.compile(r"\{% (if|elif|else|endif)(?: (.+))? %\}")
RAW = re.compile(r"\{% raw %\}(.*)\{% endraw %\}", re.DOTALL)
EXPRESSION = re.compile(r"\{\{ (.+) \}\}")

Value = str | bool
BACKEND_PRODUCT: Mapping[str, Value] = {
    "app_name": "product",
    "app_crate": "product",
    "app_env": "PRODUCT",
    "template_version": "1.0.0",
    "login_theme": "product",
    "backend": True,
    "web": False,
    "mobile": False,
    "pwa": False,
    "auth_enabled": False,
    "auth_oidc": False,
    "gitops.external_release": False,
    "postgres_owner_create_role": False,
}
FULL_PRODUCT: Mapping[str, Value] = {
    **BACKEND_PRODUCT,
    "web": True,
    "mobile": True,
    "pwa": True,
    "auth_enabled": True,
    "auth_oidc": True,
}


class TemplateError(ValueError):
    pass


@dataclass
class Branches:
    """One `if` of the template: whether a branch was taken and whether this one is."""

    outer: bool
    taken: bool = False
    active: bool = False

    def enter(self, condition: bool) -> None:
        self.active = self.outer and not self.taken and condition
        self.taken = self.taken or condition


def evaluate(expression: str, product: Mapping[str, Value]) -> Value:
    def value(node: ast.expr) -> Value:
        match node:
            case ast.Constant(value=str() | bool() as constant):
                return constant
            case ast.Attribute():
                name = ast.unparse(node).removeprefix("context.")
                if name not in product:
                    raise TemplateError(f"the product has no value for context.{name}")
                return product[name]
            case ast.UnaryOp(op=ast.Not(), operand=operand):
                return not value(operand)
            case ast.BoolOp(op=ast.And(), values=values):
                return all([value(operand) for operand in values])
            case ast.BoolOp(op=ast.Or(), values=values):
                return any([value(operand) for operand in values])
            case ast.IfExp(test=test, body=body, orelse=other):
                return value(body) if value(test) else value(other)
        raise TemplateError(f"unsupported expression: {expression}")

    return value(ast.parse(expression, mode="eval").body)


def change_branch(
    open_ifs: list[Branches], active: bool, statement: re.Match[str], product: Mapping[str, Value]
) -> None:
    keyword, condition = statement.groups()
    if keyword == "if":
        open_ifs.append(Branches(outer=active))
    elif not open_ifs:
        raise TemplateError(f"no open if for {statement[0]}")
    if keyword == "endif":
        open_ifs.pop()
    else:
        open_ifs[-1].enter(keyword == "else" or bool(evaluate(condition, product)))


def rendered(template: str, product: Mapping[str, Value]) -> Iterator[str]:
    open_ifs: list[Branches] = []
    for part in TAG.split(template):
        active = not open_ifs or open_ifs[-1].active
        if statement := STATEMENT.fullmatch(part):
            change_branch(open_ifs, active, statement, product)
        elif raw := RAW.fullmatch(part):
            if active:
                yield raw[1]
        elif expression := EXPRESSION.fullmatch(part):
            value = evaluate(expression[1], product)
            if active:
                yield str(value)
        elif TAG.fullmatch(part):
            raise TemplateError(f"unsupported template syntax: {part}")
        elif active:
            yield part
    if open_ifs:
        raise TemplateError("an if has no endif")


def render(template: str, product: Mapping[str, Value]) -> str:
    return "".join(rendered(template, product))
