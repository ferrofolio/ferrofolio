# SPDX-License-Identifier: AGPL-3.0-only
"""The writes of the templates and the MCP configuration (slice P7):
POST, PUT and DELETE /api/v1/templates, PUT /api/v1/mcp/config and
POST /api/v1/mcp/config/token.

Every case runs against a fresh copy of its database, as in `writes.py`, and the
fixtures record the answer and what the request changed (`harness.changes`). The
household database holds templates of every feature and an MCP configuration with
a placeholder token; its invalid variant an unreadable template and a category
access pydantic coerces. A token the MCP routes generate is recorded as
`<token:N>`, never in clear.
"""

import json

from application.use_cases.create_template import CreateTemplateImpl
from application.use_cases.delete_template import DeleteTemplateImpl
from application.use_cases.regenerate_mcp_token import RegenerateMcpTokenImpl
from application.use_cases.update_mcp_config import UpdateMcpConfigImpl
from application.use_cases.update_template import UpdateTemplateImpl
from infrastructure.controller.routes.create_template import create_template
from infrastructure.controller.routes.delete_template import delete_template
from infrastructure.controller.routes.regenerate_mcp_token import regenerate_mcp_token
from infrastructure.controller.routes.update_mcp_config import update_mcp_config
from infrastructure.controller.routes.update_template import update_template
from infrastructure.repository.mcp.mcp_config_repository import McpConfigRepository
from infrastructure.repository.templates.template_repository import (
    TemplateRepository,
)

from db_routes.harness import EMPTY, Slice, case
from db_routes.household import HOUSEHOLD, HOUSEHOLD_INVALID, template_id

TEMPLATES_PATH = "/api/v1/templates"
MCP_PATH = "/api/v1/mcp/config"
TOKEN_PATH = "/api/v1/mcp/config/token"
UNKNOWN = "00000000-0000-4000-8000-000000000000"


def register(app, client):
    templates = TemplateRepository(client)
    configs = McpConfigRepository(client)
    create_uc = CreateTemplateImpl(templates)
    update_uc = UpdateTemplateImpl(templates)
    delete_uc = DeleteTemplateImpl(templates)
    update_mcp_uc = UpdateMcpConfigImpl(configs)
    token_uc = RegenerateMcpTokenImpl(configs)

    @app.route(TEMPLATES_PATH, methods=["POST"])
    async def create_template_route():
        return await create_template(create_uc)

    @app.route(TEMPLATES_PATH, methods=["PUT"])
    async def update_template_route():
        return await update_template(update_uc)

    @app.route(f"{TEMPLATES_PATH}/<template_id>", methods=["DELETE"])
    async def delete_template_route(template_id):
        return await delete_template(delete_uc, template_id)

    @app.route(MCP_PATH, methods=["PUT"])
    async def update_mcp_route():
        return await update_mcp_config(update_mcp_uc)

    @app.route(TOKEN_PATH, methods=["POST"])
    async def token_route():
        return await regenerate_mcp_token(token_uc)


def _write(method, path):
    def make(name, database, body=None, **options):
        compare = options.pop("compare", None)
        if compare is None:
            unforwarded = options.get("session", "valid") == "valid" and options.get(
                "unlocked", True
            )
            compare = (
                "full"
                if unforwarded and not options.get("passed_on", False)
                else "forwarded"
            )
        return case(
            f"{method}: {name}",
            database,
            path,
            method=method,
            body=body,
            compare=compare,
            **options,
        )

    return make


def _raw(name, database, path, method, body):
    """A JSON body sent as text: the fixtures sort the keys of a `body`, but the
    order of the categories reaches what Python stores."""
    return case(
        f"{method}: {name}",
        database,
        path,
        method=method,
        raw_body=body if isinstance(body, str) else json.dumps(body),
        content_type="application/json",
    )


def _text_body(name, database, path, method):
    """A body without a JSON content type, which Quart does not read."""
    return case(
        f"{method}: {name}",
        database,
        path,
        method=method,
        raw_body='{"name": "x"}',
        content_type="text/plain",
    )


TEMPLATE = {
    "name": "Neue Konten",
    "feature": "POSITION",
    "type": "IMPORT",
    "fields": [
        {"field": "name", "custom_name": "Kontoname"},
        {"field": "type", "default": "CHECKING"},
        {"field": "total", "default": 0},
        {"field": "currency", "custom_name": "", "default": "eur"},
        {"field": "iban", "default": None},
    ],
    "products": ["ACCOUNT"],
}


def _with_field(field, **template):
    return {**TEMPLATE, **template, "fields": [field]}


def create_cases():
    post = _write("POST", TEMPLATES_PATH)
    loans = {"products": ["LOAN"]}
    return [
        post("a template", "household", TEMPLATE),
        post("a template in an empty database", "empty", TEMPLATE),
        post(
            "every product, the first product's defaults",
            "household",
            {**TEMPLATE, "products": [], "fields": [{"field": "type"}]},
        ),
        post(
            "products in another order than the matrix",
            "household",
            {
                **TEMPLATE,
                "products": ["FUND", "STOCK_ETF"],
                "fields": [{"field": "type", "default": "MUTUAL_FUND"}],
            },
        ),
        post(
            "a float default",
            "household",
            _with_field({"field": "total", "default": 1.50}),
        ),
        post(
            "a large float default",
            "household",
            _with_field({"field": "total", "default": 1e16}),
        ),
        post(
            "a decimal default as text",
            "household",
            _with_field({"field": "total", "default": " 1_000.5 "}),
        ),
        post(
            "a decimal default Python's Decimal reads alone",
            "household",
            _with_field({"field": "total", "default": "NaN"}),
            passed_on=True,
        ),
        post(
            "a decimal default that is a boolean",
            "household",
            _with_field({"field": "total", "default": True}),
        ),
        post(
            "an integer default",
            "household",
            _with_field({"field": "fixed_years", "default": "12"}, **loans),
        ),
        post(
            "an integer default with a fraction",
            "household",
            _with_field({"field": "fixed_years", "default": 1.5}, **loans),
        ),
        post(
            "an integer default as a float",
            "household",
            _with_field({"field": "fixed_years", "default": 2.0}, **loans),
        ),
        post(
            "an integer default as decimal text",
            "household",
            _with_field({"field": "fixed_years", "default": "1.0"}, **loans),
        ),
        post(
            "an integer default that is a boolean",
            "household",
            _with_field({"field": "fixed_years", "default": False}, **loans),
        ),
        post(
            "an enum default not allowed",
            "household",
            _with_field({"field": "type", "default": "NOPE", "custom_name": "Art"}),
        ),
        post(
            "an unknown currency",
            "household",
            _with_field({"field": "currency", "default": "XYZ"}),
        ),
        post(
            "a currency that is a number",
            "household",
            _with_field({"field": "currency", "default": 5}),
        ),
        post(
            "a currency beyond ASCII",
            "household",
            _with_field({"field": "currency", "default": "eür"}),
            passed_on=True,
        ),
        post(
            "a date default",
            "household",
            {
                **TEMPLATE,
                "feature": "TRANSACTIONS",
                "fields": [{"field": "date", "default": "2026-01-01"}],
            },
        ),
        post(
            "a boolean default that is text",
            "household",
            {
                **TEMPLATE,
                "feature": "AUTO_CONTRIBUTIONS",
                "products": None,
                "fields": [{"field": "active", "default": "yes"}],
            },
        ),
        post(
            "a boolean default",
            "household",
            {
                **TEMPLATE,
                "feature": "AUTO_CONTRIBUTIONS",
                "products": None,
                "fields": [{"field": "active", "default": False}],
            },
        ),
        post(
            "a default that is a list",
            "household",
            _with_field({"field": "name", "default": ["a"]}),
            passed_on=True,
        ),
        post(
            "an existing name and type",
            "household",
            {**TEMPLATE, "name": "Konten Export", "type": "EXPORT"},
        ),
        post(
            "an existing name of another type",
            "household",
            {**TEMPLATE, "name": "Konten Export"},
        ),
        post("no name", "household", {"feature": "POSITION"}),
        post("an unknown feature", "household", {**TEMPLATE, "feature": "X"}),
        post("a null feature", "household", {**TEMPLATE, "feature": None}),
        post(
            "a feature that is a number",
            "household",
            {**TEMPLATE, "feature": 5},
            passed_on=True,
        ),
        post("no type", "household", {"name": "x", "feature": "POSITION"}),
        post("an unknown type", "household", {**TEMPLATE, "type": "import"}),
        post("null fields", "household", {**TEMPLATE, "fields": None}),
        post(
            "fields that are text",
            "household",
            {**TEMPLATE, "fields": "name"},
            passed_on=True,
        ),
        post("a field without a key", "household", _with_field({"custom_name": "x"})),
        post("an empty field key", "household", _with_field({"field": ""})),
        post("an unknown field key", "household", _with_field({"field": "nope"})),
        post(
            "a field key that is a number",
            "household",
            _with_field({"field": 5}),
            passed_on=True,
        ),
        post(
            "a field that is not an object",
            "household",
            {**TEMPLATE, "fields": ["name"]},
            passed_on=True,
        ),
        post(
            "a custom name that is a number",
            "household",
            _with_field({"field": "name", "custom_name": 5}),
            passed_on=True,
        ),
        post("an unknown product", "household", {**TEMPLATE, "products": ["X"]}),
        post(
            "products that are text",
            "household",
            {**TEMPLATE, "products": "ACCOUNT"},
            passed_on=True,
        ),
        post(
            "a name that is a number",
            "household",
            {**TEMPLATE, "name": 5},
            passed_on=True,
        ),
        post(
            "an unknown field before a name that is a number",
            "household",
            {**TEMPLATE, "name": 5, "fields": [{"field": "nope"}]},
        ),
        post("an empty list as body", "household", []),
        post("a list", "household", [1], passed_on=True),
        _text_body("a body that is not JSON", "household", TEMPLATES_PATH, "POST"),
        post("no session", "household", TEMPLATE, session="none"),
        post("locked", "household", TEMPLATE, session="none", unlocked=False),
    ]


def update_cases():
    put = _write("PUT", TEMPLATES_PATH)
    existing = template_id(1)
    changed = {**TEMPLATE, "id": existing, "type": "EXPORT", "products": None}
    return [
        put("a template", "household", changed),
        put(
            "a template named in braces and upper case",
            "household",
            {**changed, "id": "{" + existing.upper() + "}"},
        ),
        put("an unknown template", "household", {**changed, "id": UNKNOWN}),
        put("no id", "household", TEMPLATE),
        put("an invalid id", "household", {**changed, "id": "x"}),
        put(
            "an id that is a number", "household", {**changed, "id": 5}, passed_on=True
        ),
        put(
            "a default every product's text field allows",
            "household",
            {**changed, "fields": [{"field": "type", "default": "NOPE"}]},
        ),
        put(
            "an invalid default",
            "household",
            {
                **changed,
                "products": ["ACCOUNT"],
                "fields": [{"field": "type", "default": "NOPE"}],
            },
        ),
        put(
            "an unknown template with an invalid default",
            "household",
            {**changed, "id": UNKNOWN, "fields": [{"field": "type", "default": "X"}]},
        ),
        put(
            "a template Python cannot read",
            "household_invalid",
            {**changed, "id": template_id(90)},
            passed_on=True,
        ),
        put("no session", "household", changed, session="none"),
    ]


def delete_cases():
    def delete(name, database, template, **options):
        return _write("DELETE", f"{TEMPLATES_PATH}/{template}")(
            name, database, **options
        )

    return [
        delete("a template", "household", template_id(3)),
        delete("an unknown template", "household", UNKNOWN),
        delete("in braces", "household", "{" + template_id(4) + "}"),
        delete("an invalid id", "household", "x"),
        delete("no session", "household", template_id(3), session="none"),
    ]


def mcp_cases():
    put = _write("PUT", MCP_PATH)
    post = _write("POST", TOKEN_PATH)
    access = {
        "crypto": {"read_enabled": True, "write_enabled": False, "extra": 1},
        "market_data": {},
        "budget": {"read_enabled": False, "write_enabled": False},
    }
    return [
        put(
            "enabled without a token",
            "empty",
            {"enabled": True, "read_only": True},
        ),
        put(
            "disabled without a token",
            "empty",
            {"enabled": False, "read_only": False, "category_access": None},
        ),
        _raw(
            "new categories in the order of the request",
            "empty",
            MCP_PATH,
            "PUT",
            {"enabled": False, "read_only": True, "category_access": access},
        ),
        _raw(
            "keeping the token, merging the categories",
            "household",
            MCP_PATH,
            "PUT",
            {"enabled": True, "read_only": False, "category_access": access},
        ),
        _raw(
            "a category given twice",
            "empty",
            MCP_PATH,
            "PUT",
            '{"enabled": true, "read_only": false, "category_access": {"crypto": {}, '
            '"budget": {"read_enabled": false, "write_enabled": false}, '
            '"crypto": {"write_enabled": false}}}',
        ),
        put(
            "disabled, the token kept",
            "household",
            {"enabled": False, "read_only": True, "category_access": {}},
        ),
        put("a list", "household", [1]),
        put("enabled as text", "household", {"enabled": "true", "read_only": True}),
        put("no read_only", "household", {"enabled": True}),
        put(
            "categories that are a list",
            "household",
            {"enabled": True, "read_only": True, "category_access": []},
        ),
        put(
            "an unknown category",
            "household",
            {"enabled": True, "read_only": True, "category_access": {"POSITIONS": {}}},
        ),
        put(
            "a flag that is a number",
            "household",
            {
                "enabled": True,
                "read_only": True,
                "category_access": {"positions": {"read_enabled": 1}},
            },
        ),
        put(
            "writing without reading",
            "household",
            {
                "enabled": True,
                "read_only": True,
                "category_access": {"positions": {"read_enabled": False}},
            },
        ),
        put(
            "an access that is not an object",
            "household",
            {
                "enabled": True,
                "read_only": True,
                "category_access": {"positions": None},
            },
        ),
        _text_body("a body that is not JSON", "household", MCP_PATH, "PUT"),
        put(
            "a stored access pydantic coerces",
            "household_invalid",
            {"enabled": True, "read_only": True},
            passed_on=True,
        ),
        put(
            "no session",
            "household",
            {"enabled": True, "read_only": True},
            session="none",
        ),
        put(
            "locked",
            "household",
            {"enabled": True, "read_only": True},
            session="none",
            unlocked=False,
        ),
        post("a new token", "household"),
        post("a token in an empty database", "empty"),
        post(
            "a stored access pydantic coerces",
            "household_invalid",
            passed_on=True,
        ),
        post("no session", "household", session="none"),
    ]


def _slice(name, cases):
    return Slice(
        name,
        (EMPTY, HOUSEHOLD, HOUSEHOLD_INVALID),
        register,
        cases,
        writes=True,
    )


CREATE_SLICE = _slice("template_creates", create_cases)
UPDATE_SLICE = _slice("template_updates", update_cases)
DELETE_SLICE = _slice("template_deletes", delete_cases)
MCP_SLICE = _slice("mcp_config_writes", mcp_cases)
SLICES = [CREATE_SLICE, UPDATE_SLICE, DELETE_SLICE, MCP_SLICE]
