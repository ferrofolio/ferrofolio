# SPDX-License-Identifier: AGPL-3.0-only
"""The positions: GET /api/v1/positions.

The portfolio database (portfolio.py) holds positions of every product type; the
cases read all of them and those of single entities, with the entity ids in every
spelling pydantic reads and some it rejects. The invalid database holds one
unusual stored value per entity, so that a query for one entity shows how Python
answers that value.

The route reads the clock twice: the profitability of factoring and real estate
crowdfunding counts up to today, and so does the next payment date of a loan
without one stored. The recording fixes both at TODAY, which the Rust test sets as
its clock. `functions` records `_calculate_next_loan_payment_date` for many loans
and days.
"""

from datetime import date, datetime

from db_routes import portfolio
from db_routes.harness import EMPTY, Slice, case

import application.use_cases.get_position as get_position_module
import domain.profitability as profitability_module
from application.use_cases.get_position import (
    GetPositionImpl,
    _calculate_next_loan_payment_date,
)
from domain.dezimal import Dezimal
from domain.global_position import Loan, LoanType
from infrastructure.controller.routes.positions import positions
from infrastructure.repository.entity.entity_repository import EntitySQLRepository
from infrastructure.repository.position.position_repository import (
    PositionSQLRepository,
)

PATH = "/api/v1/positions"
TODAY = portfolio.TODAY


class _Today:
    """The day the clock answers in the route."""

    value = TODAY


class FixedDate(date):
    @classmethod
    def today(cls):
        return _Today.value


class FixedDateTime(datetime):
    @classmethod
    def now(cls, tz=None):
        today = _Today.value
        return datetime(today.year, today.month, today.day, 12, tzinfo=tz)


def register(app, client):
    use_case = GetPositionImpl(
        PositionSQLRepository(client), EntitySQLRepository(client)
    )

    @app.route(PATH, methods=["GET"])
    async def positions_route():
        _Today.value = TODAY
        original_date = get_position_module.date
        original_datetime = profitability_module.datetime
        get_position_module.date = FixedDate
        profitability_module.datetime = FixedDateTime
        try:
            return await positions(use_case)
        finally:
            get_position_module.date = original_date
            profitability_module.datetime = original_datetime


TR = str(portfolio.TR)


def cases():
    def get(name, database, **options):
        return case(name, database, PATH, **options)

    def passed_on(name, database, **options):
        return get(name, database, compare="forwarded", passed_on=True, **options)

    def entity(name, entity_id):
        return get(name, "portfolio", query=f"entity={entity_id}")

    entries = [
        get("no positions", "empty"),
        get("positions", "portfolio"),
        entity("Trade Republic: two accounts and a manual position", TR),
        entity("Binance: crypto and derivatives", portfolio.BIN),
        entity("a linked bank: loans, cards, deposits, credits", portfolio.EXT_LINKED),
        entity(
            "a bank whose link lapsed: factoring, real estate, crowdlending",
            portfolio.EXT_UNLINKED,
        ),
        entity("a disabled entity", portfolio.EXT_NEVER),
        entity("a manual bank in the last import", portfolio.MANUAL_BANK),
        entity("a manual bank only in an older import", portfolio.MANUAL_OLD),
        entity("a manual wallet", portfolio.MANUAL_WALLET),
        entity("Bitcoin wallets", portfolio.BTC),
        entity("Ethereum wallets", portfolio.ETH),
        entity("commodities", portfolio.COMMODITY),
        entity("an unknown entity", "00000000-0000-4000-8000-000000000000"),
        get(
            "two entities",
            "portfolio",
            query=f"entity={portfolio.MANUAL_BANK}&entity={portfolio.EXT_LINKED}",
        ),
        get("the same entity twice", "portfolio", query=f"entity={TR}&entity={TR}"),
        entity("an id in upper case", TR.upper()),
        entity("an id in braces", "%7B" + TR + "%7D"),
        entity("an id as a URN", "urn:uuid:" + TR),
        entity("an id without hyphens", TR.replace("-", "")),
        get(
            "other parameters are ignored",
            "portfolio",
            query="real=false&products=ACCOUNT&entities=x",
        ),
        passed_on("an id pydantic rejects", "portfolio", query="entity=not-a-uuid"),
        passed_on("an empty id", "portfolio", query="entity="),
        passed_on("an id with a space", "portfolio", query=f"entity=+{TR}"),
        passed_on(
            "an id in braces without hyphens",
            "portfolio",
            query="entity=%7B" + TR.replace("-", "") + "%7D",
        ),
        passed_on(
            "an id as an upper-case URN", "portfolio", query="entity=URN:UUID:" + TR
        ),
        passed_on(
            "a valid id with a rejected one",
            "portfolio",
            query=f"entity={TR}&entity=x",
        ),
        passed_on("values only Python reads", "portfolio_invalid"),
    ]
    for number, description, _, _ in portfolio.INVALID_CASES:
        name = f"invalid database: {description}"
        query = f"entity={portfolio.invalid_entity(number)}"
        if number in (0, 12, 13):
            entries.append(get(name, "portfolio_invalid", query=query))
        else:
            entries.append(passed_on(name, "portfolio_invalid", query=query))
    entries += [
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
        get(
            "locked",
            "portfolio",
            session="none",
            unlocked=False,
            compare="forwarded",
        ),
        get(
            "locked with an ended session",
            "portfolio",
            session="unknown",
            unlocked=False,
            compare="forwarded",
        ),
    ]
    return entries


# Creations and maturities around month ends, leap days, today and the end of the
# range, on several days.
DAYS = [TODAY, date(2026, 12, 31), date(2028, 2, 29), date(2027, 1, 30)]
CREATIONS = [
    date(1, 1, 1),
    date(2024, 1, 31),
    date(2024, 2, 29),
    date(2026, 10, 31),
    date(2026, 11, 18),
    date(2026, 11, 19),
    date(2027, 3, 1),
    date(9999, 12, 31),
]
MATURITIES = [
    date(2026, 11, 18),
    date(2026, 11, 19),
    date(2026, 12, 31),
    date(2028, 2, 29),
    date(2030, 1, 31),
    date(9999, 12, 31),
]


def _next_payment_dates():
    entries = []
    zero = Dezimal("0")
    for today in DAYS:
        _Today.value = today
        original = get_position_module.date
        get_position_module.date = FixedDate
        try:
            for creation in CREATIONS:
                for maturity in MATURITIES:
                    loan = Loan(
                        id=None,
                        type=LoanType.STANDARD,
                        currency="EUR",
                        current_installment=zero,
                        interest_rate=zero,
                        loan_amount=zero,
                        creation=creation,
                        maturity=maturity,
                        principal_outstanding=zero,
                    )
                    try:
                        result = _calculate_next_loan_payment_date(loan)
                        outcome = {"ok": result.isoformat() if result else None}
                    except Exception as error:  # noqa: BLE001 - every failure is recorded
                        outcome = {"error": type(error).__name__}
                    entries.append(
                        [
                            creation.isoformat(),
                            maturity.isoformat(),
                            today.isoformat(),
                            outcome,
                        ]
                    )
        finally:
            get_position_module.date = original
    _Today.value = TODAY
    return entries


def functions():
    return {"next_payment_date": _next_payment_dates()}


SLICE = Slice(
    "positions",
    (EMPTY, portfolio.PORTFOLIO, portfolio.PORTFOLIO_INVALID),
    register=register,
    cases=cases,
    functions=functions,
    context={"today": TODAY.isoformat()},
)
