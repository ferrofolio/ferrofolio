# SPDX-License-Identifier: AGPL-3.0-only
"""The forecast of the net worth: POST /api/v1/forecast (slice P7).

The forecast reads the positions, the periodic and pending flows, the
contributions and the properties, and computes in each currency on its own, so
it needs no exchange rate. The portfolio database (portfolio.py, ledger.py) holds
positions of every product with maturing deposits, factoring and real estate
crowdfunding, loans, contributions into stocks, funds, a fund portfolio and
crypto, and flows; the household database properties with linked and unlinked
mortgages, rent, costs and taxes. The databases of the contributions, the flows
and the pending flows hold each of those in many forms.

The route reads only, but the slice records like a write slice, so that the Rust
test also checks that it changes nothing. It reads the clock, which the recording
fixes at TODAY (`context`, set by the Rust test).
"""

from datetime import date, datetime

import application.use_cases.forecast as forecast_module
import domain.profitability as profitability_module
from application.use_cases.forecast import ForecastImpl
from infrastructure.controller.routes.forecast import forecast
from infrastructure.repository.auto_contributions.auto_contributions_repository import (
    AutoContributionsSQLRepository,
)
from infrastructure.repository.earnings_expenses.pending_flow_repository import (
    PendingFlowRepository,
)
from infrastructure.repository.earnings_expenses.periodic_flow_repository import (
    PeriodicFlowRepository,
)
from infrastructure.repository.entity.entity_repository import EntitySQLRepository
from infrastructure.repository.position.position_repository import (
    PositionSQLRepository,
)
from infrastructure.repository.real_estate.real_estate_repository import (
    RealEstateRepository,
)

from domain.auto_contributions import (
    AutoContributions,
    ContributionFrequency,
    ContributionTargetType,
    PeriodicContribution,
)
from domain.dezimal import Dezimal
from domain.entity import Entity, EntityOrigin, EntityType
from domain.entity_account import EntityAccount
from domain.fetch_record import DataSource
from domain.global_position import (
    Account,
    Accounts,
    AccountType,
    Deposit,
    Deposits,
    FundDetail,
    FundInvestments,
    FundPortfolio,
    FundPortfolios,
    FundType,
    GlobalPosition,
    InterestType,
    Loan,
    Loans,
    LoanType,
    ProductType,
)
from infrastructure.repository.entity_account.entity_account_repository import (
    EntityAccountRepository,
)
from uuid import UUID

from db_routes import contributions, pending_flows, periodic_flows, portfolio, timelines
from db_routes.harness import EMPTY, Scenario, Slice, case
from db_routes.household import HOUSEHOLD, HOUSEHOLD_INVALID
from db_routes.manual import MANUAL

PATH = "/api/v1/forecast"
TODAY = portfolio.TODAY


class FixedDate(date):
    @classmethod
    def today(cls):
        return TODAY


class FixedDateTime(datetime):
    @classmethod
    def now(cls, tz=None):
        return datetime(TODAY.year, TODAY.month, TODAY.day, 12, tzinfo=tz)


# --- The forecast database ----------------------------------------------------
# What the shared databases do not hold: contributions into a fund portfolio,
# spread over its funds or, without funds, added to its account; maturities paid
# into an account of another currency or, without accounts, into the cash; a
# mixed-rate loan with a fixed period and Euribor.


def _uuid(prefix, number):
    return UUID(f"{prefix}-0000-4000-8000-{number:012d}")


BANK = _uuid("f7000000", 1)
BROKER = _uuid("f7000000", 2)
BANK_ACCOUNT = _uuid("ea700000", 1)
BROKER_ACCOUNT = _uuid("ea700000", 2)
CREATED = datetime.fromisoformat("2026-01-01T10:00:00+01:00")


def _entity(entity_id, name):
    return Entity(
        id=entity_id,
        name=name,
        natural_id=None,
        type=EntityType.FINANCIAL_INSTITUTION,
        origin=EntityOrigin.MANUAL,
        icon_url=None,
    )


def _account(number, total, account_type, currency="EUR", iban=None):
    return Account(
        id=_uuid("e7000000", number),
        total=Dezimal(total),
        currency=currency,
        type=account_type,
        iban=iban,
    )


def _fund(number, value, portfolio_id):
    return FundDetail(
        id=_uuid("e7000000", number),
        name=f"Fund {number}",
        isin=f"LU00000000{number:02d}",
        market=None,
        shares=Dezimal("10"),
        market_value=Dezimal(value),
        currency="EUR",
        type=FundType.MUTUAL_FUND,
        initial_investment=Dezimal("1000"),
        portfolio=FundPortfolio(id=portfolio_id, name="Depot"),
    )


def _deposit(number, amount, currency, maturity, interests=None):
    return Deposit(
        id=_uuid("e7000000", number),
        name=f"Deposit {number}",
        amount=Dezimal(amount),
        currency=currency,
        interest_rate=Dezimal("0.03"),
        creation=datetime.fromisoformat("2026-01-01T00:00:00+01:00"),
        maturity=date.fromisoformat(maturity),
        expected_interests=Dezimal(interests) if interests is not None else None,
    )


PORTFOLIO_ID = _uuid("e7000000", 10)
PORTFOLIO_ACCOUNT = _account(11, "100", AccountType.FUND_PORTFOLIO, iban="PF-1")

POSITIONS = [
    GlobalPosition(
        id=_uuid("97000000", 1),
        entity=_entity(BANK, "Forecast Bank"),
        date=datetime.fromisoformat("2026-11-15T10:00:00+01:00"),
        products={
            ProductType.ACCOUNT: Accounts(
                [
                    PORTFOLIO_ACCOUNT,
                    _account(12, "50", AccountType.FUND_PORTFOLIO, iban="PF-EMPTY"),
                    _account(13, "1000", AccountType.SAVINGS),
                    _account(14, "200", AccountType.VIRTUAL_WALLET, currency="USD"),
                ]
            ),
            ProductType.FUND_PORTFOLIO: FundPortfolios(
                [
                    FundPortfolio(
                        id=PORTFOLIO_ID,
                        name="Depot",
                        currency="EUR",
                        initial_investment=Dezimal("2000"),
                        market_value=Dezimal("2300"),
                        account_id=PORTFOLIO_ACCOUNT.id,
                    )
                ]
            ),
            ProductType.FUND: FundInvestments(
                [_fund(15, "1300", PORTFOLIO_ID), _fund(16, "1000", PORTFOLIO_ID)]
            ),
            ProductType.DEPOSIT: Deposits(
                [
                    _deposit(17, "5000", "GBP", "2027-03-01"),
                    _deposit(18, "1000", "EUR", "2026-12-31", "-5"),
                    _deposit(19, "700", "EUR", "2035-01-01"),
                ]
            ),
            ProductType.LOAN: Loans(
                [
                    Loan(
                        id=_uuid("e7000000", 20),
                        type=LoanType.MORTGAGE,
                        currency="EUR",
                        current_installment=Dezimal("900"),
                        interest_rate=Dezimal("0.01"),
                        loan_amount=Dezimal("200000"),
                        creation=date(2025, 3, 31),
                        maturity=date(2055, 3, 31),
                        principal_outstanding=Dezimal("190000"),
                        interest_type=InterestType.MIXED,
                        fixed_years=2,
                        fixed_interest_rate=Dezimal("0.015"),
                        euribor_rate=Dezimal("0.025"),
                    )
                ]
            ),
        },
        source=DataSource.REAL,
        entity_account_id=BANK_ACCOUNT,
    ),
    GlobalPosition(
        id=_uuid("97000000", 2),
        entity=_entity(BROKER, "Forecast Broker"),
        date=datetime.fromisoformat("2026-11-15T10:00:00+01:00"),
        products={
            ProductType.DEPOSIT: Deposits(
                [_deposit(21, "300", "CHF", "2027-06-30", "9")]
            )
        },
        source=DataSource.REAL,
        entity_account_id=BROKER_ACCOUNT,
    ),
]


def _contribution(number, target, target_type, frequency, amount, since):
    return PeriodicContribution(
        id=_uuid("c7000000", number),
        alias=None,
        target=target,
        target_name=None,
        target_type=target_type,
        amount=Dezimal(amount),
        currency="EUR",
        since=since,
        until=None,
        frequency=frequency,
        active=True,
        source=DataSource.MANUAL,
    )


CONTRIBUTIONS = [
    _contribution(
        1,
        "PF-1",
        ContributionTargetType.FUND_PORTFOLIO,
        ContributionFrequency.MONTHLY,
        "100",
        date(2026, 1, 31),
    ),
    _contribution(
        2,
        "PF-EMPTY",
        ContributionTargetType.FUND_PORTFOLIO,
        ContributionFrequency.BIWEEKLY,
        "20",
        date(2026, 11, 1),
    ),
    _contribution(
        3,
        "PF-NONE",
        ContributionTargetType.FUND_PORTFOLIO,
        ContributionFrequency.QUARTERLY,
        "5",
        date(2027, 1, 1),
    ),
    _contribution(
        4,
        "LU0000000016",
        ContributionTargetType.FUND,
        ContributionFrequency.SEMIANNUAL,
        "33.33",
        date(2025, 5, 31),
    ),
]


async def fill_forecast(client):
    entities = EntitySQLRepository(client)
    accounts = EntityAccountRepository(client)
    for entity_id, account_id, name in (
        (BANK, BANK_ACCOUNT, "Forecast Bank"),
        (BROKER, BROKER_ACCOUNT, "Forecast Broker"),
    ):
        await entities.insert(_entity(entity_id, name))
        await accounts.create(
            EntityAccount(id=account_id, entity_id=entity_id, created_at=CREATED)
        )
    positions = PositionSQLRepository(client)
    for position in POSITIONS:
        await positions.save(position)
    await AutoContributionsSQLRepository(client).save(
        BANK, AutoContributions(periodic=CONTRIBUTIONS), DataSource.MANUAL
    )


FORECAST_TABLES = {
    "entities": (),
    "entity_accounts": (),
    "global_positions": (),
    "account_positions": (),
    "fund_portfolios": (),
    "fund_positions": (),
    "deposit_positions": (),
    "loan_positions": (),
    "periodic_contributions": ("created_at",),
}


def _own_entities(connection, table, columns, rows):
    """The migrations seed entities with new ids; compare only this scenario's."""
    if table != "entities":
        return rows
    index = columns.index("id")
    return [row for row in rows if row[index] in (str(BANK), str(BROKER))]


FORECAST = Scenario("forecast", fill_forecast, FORECAST_TABLES, _own_entities)


def register(app, client):
    use_case = ForecastImpl(
        PositionSQLRepository(client),
        AutoContributionsSQLRepository(client),
        PeriodicFlowRepository(client),
        PendingFlowRepository(client),
        RealEstateRepository(client),
        EntitySQLRepository(client),
    )

    @app.route(PATH, methods=["POST"])
    async def forecast_route():
        patched = [
            (forecast_module, "date", FixedDate),
            (profitability_module, "datetime", FixedDateTime),
        ]
        originals = [getattr(module, name) for module, name, _ in patched]
        for module, name, value in patched:
            setattr(module, name, value)
        try:
            return await forecast(use_case)
        finally:
            for (module, name, _), original in zip(patched, originals):
                setattr(module, name, original)


def post(name, database, body=None, **options):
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
        name, database, PATH, method="POST", body=body, compare=compare, **options
    )


GROWTH = {
    "avg_annual_market_increase": 0.07,
    "avg_annual_crypto_increase": "0.1",
    "avg_annual_commodity_increase": 0.03,
}


def cases():
    entries = []
    for database in (
        "portfolio",
        "household",
        "timelines",
        "manual",
        "empty",
        "forecast",
    ):
        entries += [
            post(f"{database}: a year ahead", database, {"target_date": "2027-11-18"}),
            post(
                f"{database}: with growth",
                database,
                {"target_date": "2031-02-28", **GROWTH},
            ),
        ]
    entries += [
        post("forecast: decades ahead", "forecast", {"target_date": "2045-12-31"}),
        post(
            "forecast: decades ahead, with growth",
            "forecast",
            {"target_date": "2045-12-31", "avg_annual_market_increase": "0.05"},
        ),
        post("portfolio: tomorrow", "portfolio", {"target_date": "2026-11-19"}),
        post(
            "portfolio: tomorrow, with growth",
            "portfolio",
            {"target_date": "2026-11-19", **GROWTH},
        ),
        post(
            "portfolio: past every maturity", "portfolio", {"target_date": "2040-01-31"}
        ),
        post(
            "portfolio: past every maturity, with growth",
            "portfolio",
            {"target_date": "2040-01-31", **GROWTH},
        ),
        post(
            "portfolio: a negative growth",
            "portfolio",
            {"target_date": "2028-05-31", "avg_annual_market_increase": -0.05},
        ),
        post(
            "household: without taxes",
            "household",
            {"target_date": "2029-12-31", "include_real_estate_taxes": False},
        ),
        post(
            "household: taxes null",
            "household",
            {"target_date": "2029-12-31", "include_real_estate_taxes": None},
        ),
        post("household: decades ahead", "household", {"target_date": "2060-06-15"}),
        post(
            "contributions: a year ahead",
            "contributions",
            {"target_date": "2027-11-18"},
        ),
        post(
            "contributions: with growth",
            "contributions",
            {"target_date": "2028-03-01", "avg_annual_market_increase": "0.06"},
        ),
        post("flows: a year ahead", "flows", {"target_date": "2027-11-18"}),
        post("flows: with growth", "flows", {"target_date": "2027-11-30", **GROWTH}),
        post("pending flows", "pending_flows", {"target_date": "2027-01-01"}),
        post(
            "pending flows, before any",
            "pending_flows",
            {"target_date": "2026-11-20"},
        ),
        post("no target date", "portfolio", {}),
        post("an empty list as body", "portfolio", []),
        case(
            "a body that is not JSON",
            "portfolio",
            PATH,
            method="POST",
            raw_body='{"target_date": "2027-01-01"}',
            content_type="text/plain",
        ),
        post("an invalid date", "portfolio", {"target_date": "2027-02-30"}),
        post("today", "portfolio", {"target_date": TODAY.isoformat()}),
        post("in the past", "portfolio", {"target_date": "2020-01-01"}),
        post(
            "a rate that is a list",
            "portfolio",
            {"target_date": "2027-01-01", "avg_annual_crypto_increase": [1]},
        ),
        post(
            "an invalid date before an invalid rate",
            "portfolio",
            {"target_date": "x", "avg_annual_market_increase": [1]},
        ),
        post(
            "a rate that is a boolean",
            "portfolio",
            {"target_date": "2027-01-01", "avg_annual_market_increase": True},
        ),
        post(
            "null rates",
            "portfolio",
            {
                "target_date": "2027-01-01",
                "avg_annual_market_increase": None,
                "avg_annual_crypto_increase": None,
            },
        ),
        post(
            "a rate Python's Decimal reads alone",
            "portfolio",
            {"target_date": "2027-01-01", "avg_annual_market_increase": "NaN"},
            passed_on=True,
        ),
        post(
            "a target date that is a number",
            "portfolio",
            {"target_date": 20270101},
            passed_on=True,
        ),
        post(
            "a target date that is a number before an invalid rate",
            "portfolio",
            {"target_date": 20270101, "avg_annual_commodity_increase": {}},
        ),
        post(
            "the end of the calendar",
            "flows",
            {"target_date": "9999-12-31"},
            passed_on=True,
        ),
        post("a list", "portfolio", [1], passed_on=True),
        post(
            "positions only Python reads",
            "portfolio_invalid",
            {"target_date": "2027-01-01"},
            passed_on=True,
        ),
        post(
            "a property only Python reads",
            "household_invalid",
            {"target_date": "2027-01-01"},
            passed_on=True,
        ),
        post(
            "a contribution only Python reads",
            "contributions_invalid",
            {"target_date": "2027-01-01"},
            passed_on=True,
        ),
        post(
            "a periodic flow only Python reads",
            "flows_invalid",
            {"target_date": "2027-01-01"},
            passed_on=True,
        ),
        post("no session", "portfolio", {"target_date": "2027-01-01"}, session="none"),
        post(
            "locked",
            "portfolio",
            {"target_date": "2027-01-01"},
            session="none",
            unlocked=False,
        ),
    ]
    return entries


SLICE = Slice(
    "forecast",
    (
        EMPTY,
        FORECAST,
        portfolio.PORTFOLIO,
        portfolio.PORTFOLIO_INVALID,
        HOUSEHOLD,
        HOUSEHOLD_INVALID,
        timelines.TIMELINES,
        MANUAL,
        contributions.CONTRIBUTIONS,
        contributions.INVALID,
        periodic_flows.FLOWS,
        periodic_flows.INVALID,
        pending_flows.FLOWS,
    ),
    register,
    cases,
    context={"today": TODAY.isoformat()},
    writes=True,
)
