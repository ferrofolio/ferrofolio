# SPDX-License-Identifier: AGPL-3.0-only
"""The AI providers: GET /api/v1/ai/providers.

The answer lists the AI clients server.py sets up, in its order, with the
features each declares and the recommended models of the presets, and reads from
the database only whether each provider has a payload. The empty database has
every provider switched off; the household database (household.py) switches some
on and lets one expire; the portfolio database switches on a compatible server.
The invalid household database holds a payload that is not an object, which
Python fails on.

The Claude agent is set up outside a container, or inside one with
`FERROFOLIO_CLAUDE_CLI_PATH`; two slices record both, as for the integrations.
"""

from db_routes import household, portfolio
from db_routes.harness import EMPTY, Slice, case

from application.use_cases.get_ai_providers import GetAIProvidersImpl
from domain.external_integration import ExternalIntegrationId
from infrastructure.client.ai.ai_model_presets import AI_MODEL_PRESETS
from infrastructure.client.ai.chatgpt.chatgpt_client import ChatGPTClient
from infrastructure.client.ai.claude_agent.claude_agent_client import ClaudeAgentClient
from infrastructure.client.ai.openai.openai_client import OpenAIClient
from infrastructure.client.ai.openai_compatible.openai_compatible_client import (
    OpenAICompatibleClient,
)
from infrastructure.client.ai.openrouter.openrouter_client import OpenRouterClient
from infrastructure.controller.routes.get_ai_providers import get_ai_providers
from infrastructure.local_models.local_models_ai_client import LocalModelsAIClient
from infrastructure.repository.external_integration.external_integration_repository import (
    ExternalIntegrationRepository,
)


PATH = "/api/v1/ai/providers"


def _client(cls):
    """A client of the class without its connections: the route reads only the
    features it declares."""
    return cls.__new__(cls)


def _register(claude_agent):
    # The order of server.py.
    clients = {
        ExternalIntegrationId.OPENROUTER: _client(OpenRouterClient),
        ExternalIntegrationId.OPENAI: _client(OpenAIClient),
        ExternalIntegrationId.OPENAI_COMPATIBLE: _client(OpenAICompatibleClient),
        ExternalIntegrationId.LOCAL_MODELS: _client(LocalModelsAIClient),
        ExternalIntegrationId.CHATGPT: _client(ChatGPTClient),
    }
    if claude_agent:
        clients[ExternalIntegrationId.CLAUDE_AGENT] = _client(ClaudeAgentClient)

    def register(app, client):
        use_case = GetAIProvidersImpl(
            ExternalIntegrationRepository(client), clients, AI_MODEL_PRESETS
        )

        @app.route(PATH, methods=["GET"])
        async def ai_providers_route():
            return await get_ai_providers(use_case)

    return register


def cases():
    def get(name, database, query=None, **options):
        return case(name, database, PATH, query=query, **options)

    return [
        get("every provider off", "empty"),
        get("providers", "household"),
        get("a compatible server", "portfolio"),
        get("for labeling", "household", "task=LABELING"),
        get("for importing", "household", "task=IMPORTING"),
        get("an empty task", "household", "task="),
        get("the first of repeated tasks", "household", "task=IMPORTING&task=x"),
        get("a task in lower case", "household", "task=labeling"),
        get("an unknown task", "household", "task=CHAT"),
        get(
            "a payload that is not an object",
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


SCENARIOS = (
    EMPTY,
    household.HOUSEHOLD,
    household.HOUSEHOLD_INVALID,
    portfolio.PORTFOLIO,
)

SLICE = Slice(
    "ai_providers",
    SCENARIOS,
    register=_register(True),
    cases=cases,
    context={"in_container": False, "claude_cli_path": False},
)

CONTAINER_SLICE = Slice(
    "ai_providers_container",
    SCENARIOS,
    register=_register(False),
    cases=cases,
    context={"in_container": True, "claude_cli_path": False},
)
