# SPDX-License-Identifier: AGPL-3.0-only
"""The integrations: GET /api/v1/integrations.

The empty database holds the integrations the migrations seed, all switched off;
the portfolio database (portfolio.py) switches some on and lets one expire. The
invalid database adds an integration without a payload schema, for which Python
raises `KeyError`.

Whether an integration is `available` depends on the clients `server.py` sets up:
the Claude agent only outside a container, or inside one with
`FERROFOLIO_CLAUDE_CLI_PATH`. Two slices record both: `integrations` outside a
container and `integrations_container` inside one without the path; `context`
names which, and the Rust test sets the same.
"""

from db_routes import portfolio
from db_routes.harness import EMPTY, Slice, case

from application.use_cases.get_external_integrations import (
    GetExternalIntegrationsImpl,
)
from domain.external_integration import ExternalIntegrationId
from infrastructure.controller.routes.get_external_integrations import (
    get_external_integrations,
)
from infrastructure.repository.external_integration.external_integration_repository import (
    ExternalIntegrationRepository,
)

PATH = "/api/v1/integrations"

# The integrations server.py always sets up a client for.
ALWAYS = [
    ExternalIntegrationId.ETHERSCAN,
    ExternalIntegrationId.GOCARDLESS,
    ExternalIntegrationId.ENABLE_BANKING,
    ExternalIntegrationId.ETHPLORER,
    ExternalIntegrationId.ZERION,
    ExternalIntegrationId.OPENROUTER,
    ExternalIntegrationId.OPENAI,
    ExternalIntegrationId.OPENAI_COMPATIBLE,
    ExternalIntegrationId.LOCAL_MODELS,
    ExternalIntegrationId.CHATGPT,
]


def _register(claude_agent):
    clients = {integration: object() for integration in ALWAYS}
    if claude_agent:
        clients[ExternalIntegrationId.CLAUDE_AGENT] = object()

    def register(app, client):
        use_case = GetExternalIntegrationsImpl(
            ExternalIntegrationRepository(client), clients
        )

        @app.route(PATH, methods=["GET"])
        async def integrations_route():
            return await get_external_integrations(use_case)

    return register


def cases():
    def get(name, database, **options):
        return case(name, database, PATH, **options)

    return [
        get("the seeded integrations", "empty"),
        get("integrations", "portfolio"),
        get(
            "an integration without a payload schema",
            "portfolio_invalid",
            compare="forwarded",
            passed_on=True,
        ),
        get(
            "no session while unlocked",
            "portfolio",
            session="none",
            compare="forwarded",
        ),
        get(
            "unknown session while unlocked",
            "portfolio",
            session="unknown",
            compare="forwarded",
        ),
        get("locked", "portfolio", session="none", unlocked=False, compare="forwarded"),
    ]


SCENARIOS = (EMPTY, portfolio.PORTFOLIO, portfolio.PORTFOLIO_INVALID)

SLICE = Slice(
    "integrations",
    SCENARIOS,
    register=_register(True),
    cases=cases,
    context={"in_container": False, "claude_cli_path": False},
)

CONTAINER_SLICE = Slice(
    "integrations_container",
    SCENARIOS,
    register=_register(False),
    cases=cases,
    context={"in_container": True, "claude_cli_path": False},
)
