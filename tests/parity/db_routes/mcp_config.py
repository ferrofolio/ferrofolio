# SPDX-License-Identifier: AGPL-3.0-only
"""The MCP configuration: GET /api/v1/mcp/config.

The empty database holds no configuration, which reads as the defaults; the
household database (household.py) one switched on with writes allowed, a token and
access for three categories; the invalid household database one whose category
access pydantic rejects. The answer joins the configuration with the catalog of
the MCP tools, which the backend registers when it starts; the recording builds
it the same way.
"""

from unittest.mock import MagicMock

from db_routes import household
from db_routes.harness import EMPTY, Slice, case

from application.use_cases.get_mcp_config import GetMcpConfigImpl
from infrastructure.controller.routes.get_mcp_config import get_mcp_config
from infrastructure.mcp.server_factory import build_mcp_server
from infrastructure.mcp.tool_catalog import McpToolCatalog
from infrastructure.repository.mcp.mcp_config_repository import McpConfigRepository


PATH = "/api/v1/mcp/config"


def _catalog():
    catalog = McpToolCatalog()
    # server.py builds a read-only and a full server on one catalog; the tools do
    # not run, so their use cases can be stand-ins.
    for writes_enabled in (False, True):
        build_mcp_server(MagicMock(), "0.0.0", writes_enabled, None, catalog)
    return catalog


def register(app, client):
    use_case = GetMcpConfigImpl(McpConfigRepository(client))
    catalog = _catalog()

    @app.route(PATH, methods=["GET"])
    async def mcp_config_route():
        return await get_mcp_config(use_case, catalog)


def cases():
    def get(name, database, **options):
        return case(name, database, PATH, **options)

    return [
        get("the defaults", "empty"),
        get("a configuration", "household"),
        get("a query is ignored", "household", query="token=x"),
        get(
            "a category access only Python reads",
            "household_invalid",
            compare="forwarded",
            passed_on=True,
        ),
        get(
            "no session while unlocked",
            "household",
            session="none",
            compare="forwarded",
        ),
        get(
            "unknown session while unlocked",
            "household",
            session="unknown",
            compare="forwarded",
        ),
        get("locked", "household", session="none", unlocked=False, compare="forwarded"),
    ]


SLICE = Slice(
    "mcp_config",
    (EMPTY, household.HOUSEHOLD, household.HOUSEHOLD_INVALID),
    register=register,
    cases=cases,
)
