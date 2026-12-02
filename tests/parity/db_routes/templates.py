# SPDX-License-Identifier: AGPL-3.0-only
"""The templates: GET /api/v1/templates and GET /api/v1/templates/fields.

The household database (household.py) holds import and export templates of every
feature, with custom names and defaults, product filters that name unknown
products, fields no product has, entries without a field, and fields and products
stored as text that is not JSON or not a list. The invalid household database adds
an import template whose field name is not a string, which pydantic rejects, and a
valid export template.

The fields are the backend's static table; the route reads no data, but needs the
data unlocked as every route does.
"""

from db_routes import household
from db_routes.harness import EMPTY, Slice, case

from application.use_cases.get_template_fields import GetTemplateFieldsImpl
from application.use_cases.get_templates import GetTemplatesImpl
from infrastructure.controller.routes.get_template_fields_route import (
    get_template_fields,
)
from infrastructure.controller.routes.get_templates import get_templates
from infrastructure.repository.templates.template_repository import (
    TemplateRepository,
)


PATH = "/api/v1/templates"
FIELDS_PATH = "/api/v1/templates/fields"


def register(app, client):
    use_case = GetTemplatesImpl(TemplateRepository(client))
    fields_use_case = GetTemplateFieldsImpl()

    @app.route(PATH, methods=["GET"])
    async def templates_route():
        return await get_templates(use_case)

    @app.route(FIELDS_PATH, methods=["GET"])
    async def template_fields_route():
        return await get_template_fields(fields_use_case)


def cases():
    def get(name, database, query=None, **options):
        return case(name, database, PATH, query=query, **options)

    def fields(name, database="household", **options):
        return case(f"fields: {name}", database, FIELDS_PATH, **options)

    return [
        get("no templates", "empty", "type=EXPORT"),
        get("export templates", "household", "type=EXPORT"),
        get("import templates", "household", "type=IMPORT"),
        get("the first of repeated types", "household", "type=IMPORT&type=EXPORT"),
        get("no type", "household"),
        get("an empty type", "household", "type="),
        get("a type in lower case", "household", "type=export"),
        get("an unknown type", "household", "type=BOTH"),
        get(
            "valid export templates next to an invalid one",
            "household_invalid",
            "type=EXPORT",
        ),
        get(
            "an import template only pydantic rejects",
            "household_invalid",
            "type=IMPORT",
            compare="forwarded",
            passed_on=True,
        ),
        get(
            "no session while unlocked",
            "household",
            "type=EXPORT",
            session="none",
            compare="forwarded",
        ),
        get(
            "unknown session while unlocked",
            "household",
            "type=EXPORT",
            session="unknown",
            compare="forwarded",
        ),
        get(
            "locked",
            "household",
            "type=EXPORT",
            session="none",
            unlocked=False,
            compare="forwarded",
        ),
        fields("every field"),
        fields("without data", "empty"),
        fields("no session while unlocked", session="none", compare="forwarded"),
        fields("locked", session="none", unlocked=False, compare="forwarded"),
    ]


SLICE = Slice(
    "templates",
    (EMPTY, household.HOUSEHOLD, household.HOUSEHOLD_INVALID),
    register=register,
    cases=cases,
)
