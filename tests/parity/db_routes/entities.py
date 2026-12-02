# SPDX-License-Identifier: AGPL-3.0-only
"""The entities: GET /api/v1/entities.

The empty database lists the native entities the migrations seed, none connected.
The portfolio database (portfolio.py) adds logins of Trade Republic and Binance,
one current, one expired and one of a deleted account, entities linked through
providers, entities the user enters, wallets and last fetches. The invalid
database holds a login whose expiration has no offset, which Python cannot compare
with the time now.

The use case compares expirations with the time now; the fixtures' expirations lie
far in the past or the future, so that the recording does not depend on the day.
The fetchers are those `server.py` sets up; only whether there is one counts.
"""

from db_routes import portfolio
from db_routes.harness import EMPTY, Slice, case

import domain.native_entities as native
from application.use_cases.get_available_entities import GetAvailableEntitiesImpl
from domain.external_integration import ExternalIntegrationId
from infrastructure.controller.routes.get_available_sources import (
    get_available_sources,
)
from infrastructure.repository.credentials.credentials_repository import (
    CredentialsRepository,
)
from infrastructure.repository.crypto.crypto_wallet_repository import (
    CryptoWalletRepository,
)
from infrastructure.repository.entity.entity_repository import EntitySQLRepository
from infrastructure.repository.entity.external_entity_repository import (
    ExternalEntityRepository,
)
from infrastructure.repository.entity_account.entity_account_repository import (
    EntityAccountRepository,
)
from infrastructure.repository.external_integration.external_integration_repository import (
    ExternalIntegrationRepository,
)
from infrastructure.repository.fetch.last_fetches_repository import (
    LastFetchesRepository,
)
from infrastructure.repository.virtual.virtual_import_repository import (
    VirtualImportRepository,
)

PATH = "/api/v1/entities"

# The fetchers of server.py, by what they fetch.
FINANCIAL_FETCHERS = {native.TRADE_REPUBLIC: object(), native.BINANCE: object()}
CRYPTO_FETCHERS = {
    entity: object()
    for entity in (
        native.BITCOIN,
        native.ETHEREUM,
        native.LITECOIN,
        native.TRON,
        native.BSC,
        native.ZERION,
    )
}
EXTERNAL_FETCHERS = {
    ExternalIntegrationId.GOCARDLESS: object(),
    ExternalIntegrationId.ENABLE_BANKING: object(),
}


def register(app, client):
    use_case = GetAvailableEntitiesImpl(
        EntitySQLRepository(client),
        ExternalEntityRepository(client),
        ExternalIntegrationRepository(client),
        CredentialsRepository(client),
        CryptoWalletRepository(client),
        LastFetchesRepository(client),
        VirtualImportRepository(client),
        FINANCIAL_FETCHERS,
        EXTERNAL_FETCHERS,
        EntityAccountRepository(client),
        CRYPTO_FETCHERS,
    )

    @app.route(PATH, methods=["GET"])
    async def entities_route():
        return await get_available_sources(use_case)


def cases():
    def get(name, database, **options):
        return case(name, database, PATH, **options)

    return [
        get("the seeded entities", "empty"),
        get("entities", "portfolio"),
        get("a query is ignored", "portfolio", query="entity=x"),
        get(
            "a login Python cannot compare",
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
        get(
            "locked with an ended session",
            "portfolio",
            session="unknown",
            unlocked=False,
            compare="forwarded",
        ),
    ]


SLICE = Slice(
    "entities",
    (EMPTY, portfolio.PORTFOLIO, portfolio.PORTFOLIO_INVALID),
    register=register,
    cases=cases,
    context={"today": portfolio.TODAY.isoformat()},
)
