# SPDX-License-Identifier: AGPL-3.0-only
"""The history of finished investments: GET /api/v1/historic.

The portfolio database (portfolio.py, ledger.py) holds finished factoring and real
estate crowdfunding investments with their related transactions: of entities that
are enabled and disabled, on an account that exists, a deleted one and none,
real and manual. The cases read pages of them in every sort the route accepts,
filtered by entity, in the spellings `uuid.UUID` reads, and by product type, and
the parameters the route rejects with `400` or fails on. The invalid database
holds one entry per entity with one value Python reads differently or fails on.
"""

from db_routes import ledger, portfolio
from db_routes.harness import EMPTY, Slice, case

from application.use_cases.get_historic import GetHistoricImpl
from infrastructure.controller.routes.historic import get_historic
from infrastructure.repository.entity.entity_repository import EntitySQLRepository
from infrastructure.repository.historic.historic_repository import (
    HistoricSQLRepository,
)

PATH = "/api/v1/historic"


def register(app, client):
    use_case = GetHistoricImpl(
        HistoricSQLRepository(client), EntitySQLRepository(client)
    )

    @app.route(PATH, methods=["GET"])
    async def historic_route():
        return await get_historic(use_case)


UNLINKED = str(portfolio.EXT_UNLINKED)
TR = str(portfolio.TR)


def cases():
    def get(name, database="portfolio", **options):
        return case(name, database, PATH, **options)

    def query(name, text, **options):
        return get(name, query=text, **options)

    def passed_on(name, text, database="portfolio"):
        return get(name, database, query=text, compare="forwarded", passed_on=True)

    entries = [
        get("no entries", "empty"),
        get("the first page"),
    ]
    for sort_by in ("maturity", "last_invest_date", "invested"):
        for order in ("asc", "desc"):
            entries.append(
                query(
                    f"sorted by {sort_by}, {order}",
                    f"sort_by={sort_by}&sort_order={order}",
                )
            )
    entries += [
        query("an empty sort is the default", "sort_by=&sort_order="),
        query("the second page of two", "page=2&limit=2"),
        query("a page beyond the last", "page=9&limit=2"),
        query("page zero", "page=0&limit=2"),
        query("a negative page", "page=-3&limit=2"),
        query("a limit of zero", "limit=0"),
        query("a negative limit is no limit", "limit=-1"),
        query("a limit with spaces and a sign", "limit=%20%2B1%20"),
        passed_on("a page int() rejects", "page=x"),
        passed_on("an empty limit", "limit="),
        passed_on("a limit beyond 64 bits", "limit=18446744073709551616"),
        passed_on("an offset beyond 64 bits", "page=4611686018427387905&limit=4"),
        query("one entity", f"entity={UNLINKED}"),
        query("two entities", f"entity={UNLINKED}&entity={TR}"),
        query("an entity in upper case", f"entity={UNLINKED.upper()}"),
        query("an entity in braces", f"entity=%7B{UNLINKED}%7D"),
        query("an entity with spaces, which uuid.UUID strips", f"entity=+{UNLINKED}+"),
        query("an entity as an upper-case URN", f"entity=URN:UUID:{UNLINKED}"),
        query("a disabled entity", f"entity={portfolio.EXT_NEVER}"),
        query("an invalid entity", "entity=not-a-uuid"),
        query("an invalid entity after a valid one", f"entity={TR}&entity=%C3%A9"),
        query("an empty entity", "entity="),
        query("factoring", "product_type=FACTORING"),
        query("real estate crowdfunding", "product_type=REAL_ESTATE_CF"),
        query(
            "both product types", "product_type=FACTORING&product_type=REAL_ESTATE_CF"
        ),
        query("a product type the history does not hold", "product_type=STOCK_ETF"),
        query("an invalid product type", "product_type=factoring"),
        query(
            "an invalid entity before an invalid product type",
            "product_type=x&entity=y",
        ),
        query(
            "an invalid product type before an invalid page", "product_type=x&page=y"
        ),
        query("an invalid sort", "sort_by=name"),
        query("a sort order in upper case", "sort_order=DESC"),
        passed_on("an invalid page before an invalid sort", "page=x&sort_by=name"),
        query(
            "every parameter",
            f"entity={UNLINKED}&product_type=REAL_ESTATE_CF&sort_by=invested&"
            "sort_order=asc&page=1&limit=1",
        ),
        query("other parameters are ignored", "real=false&search=x"),
        passed_on("values only Python reads", "limit=100", "portfolio_invalid"),
    ]
    for number, description, _, answered in ledger.INVALID_HISTORIC:
        text = f"entity={ledger.invalid_historic_entity(number)}"
        name = f"invalid database: {description}"
        if answered:
            entries.append(get(name, "portfolio_invalid", query=text))
        else:
            entries.append(passed_on(name, text, "portfolio_invalid"))
    entries += [
        get("no session while unlocked", session="none", compare="forwarded"),
        get("unknown session while unlocked", session="unknown", compare="forwarded"),
        get("locked", session="none", unlocked=False, compare="forwarded"),
        get(
            "locked with an ended session",
            session="unknown",
            unlocked=False,
            compare="forwarded",
        ),
    ]
    return entries


SLICE = Slice(
    "historic",
    (EMPTY, portfolio.PORTFOLIO, portfolio.PORTFOLIO_INVALID),
    register=register,
    cases=cases,
)
