# SPDX-License-Identifier: AGPL-3.0-only
"""The household databases of the cash flow, recurring movements, real estate,
templates and MCP configuration slices.

The household database holds two years of a household's account movements up to
TODAY, written by the Python repositories: salaries, rent, groceries, a gym, bills
every two, three, four, six and twelve months, a phone contract with two amounts
on nearly the same day, subscriptions that stopped, irregular purchases, transfers
to savings, the cash legs of purchases, movements of a disabled entity, interest
and fees, labels of every category (income, needs, wants, savings, excluded), a
currency spelled in lower case, and names and counterparties with digits,
punctuation, accents, ligatures and other scripts. One yearly movement is in USD
in December, so that every request that would need a rate is easy to tell apart;
the cases choose ranges and filters around it. Investment transactions of every
direction the budget counts, periodic flows of every frequency (enabled,
disabled, with labels of each kind, in another currency), contributions active
and inactive, of a disabled entity too, and movements the user chose to ignore.

It also holds two properties with every kind of flow, one with a loan linked to
the current loan position of an entity, one linked to a loan that a newer position
replaced and one stored with its own figures; import and export templates with
custom names and defaults, product filters and fields no product has; the MCP
configuration with category access; and AI providers switched on, expired and off.

The invalid household database holds one value per table that Python reads
differently or fails on: a property, an import template, the MCP configuration, an
AI provider's payload and an ignored movement. The export templates stay valid.
"""

from datetime import date, datetime, timedelta
from uuid import UUID

from db_routes import portfolio
from db_routes.harness import Scenario

from domain.auto_contributions import (
    AutoContributions,
    ContributionFrequency,
    ContributionTargetSubtype,
    ContributionTargetType,
    PeriodicContribution,
)
from domain.earnings_expenses import FlowFrequency, FlowType, PeriodicFlow
from domain.entity import Entity, EntityOrigin, EntityType
from domain.entity_account import EntityAccount
from domain.external_integration import ExternalIntegrationId
from domain.fetch_record import DataSource
from domain.global_position import (
    GlobalPosition,
    InstallmentFrequency,
    InterestType,
    Loan,
    Loans,
    LoanType,
    ProductType,
)
from domain.mcp import McpCategoryAccess, McpConfig, McpToolCategory
from domain.transactions import (
    AccountTx,
    CryptoCurrencyTx,
    DepositTx,
    FactoringTx,
    FundTx,
    StockTx,
    Transactions,
    TxType,
)
from infrastructure.repository.auto_contributions.auto_contributions_repository import (
    AutoContributionsSQLRepository,
)
from infrastructure.repository.earnings_expenses.periodic_flow_repository import (
    PeriodicFlowRepository,
)
from infrastructure.repository.entity.entity_repository import EntitySQLRepository
from infrastructure.repository.entity_account.entity_account_repository import (
    EntityAccountRepository,
)
from infrastructure.repository.external_integration.external_integration_repository import (
    ExternalIntegrationRepository,
)
from infrastructure.repository.mcp.mcp_config_repository import McpConfigRepository
from infrastructure.repository.position.position_repository import (
    PositionSQLRepository,
)
from infrastructure.repository.transaction.transaction_repository import (
    TransactionSQLRepository,
)

TODAY = portfolio.TODAY
d = portfolio.d
TR = portfolio.TR
BIN = portfolio.BIN
BTC = portfolio.BTC


def _id(prefix: str, number: int) -> UUID:
    return UUID(f"{prefix}-0000-4000-8000-{number:012d}")


# A bank the user entered by hand and never imported: a disabled entity.
OLD_BANK = _id("f2000000", 1)
EA_MAIN = _id("ea100000", 1)
EA_SPOT = _id("ea100000", 2)

# Labels with fixed ids, one of each category the cash flow tells apart.
LABEL_SALARY = _id("1b100000", 1)
LABEL_HOUSING = _id("1b100000", 2)
LABEL_GROCERIES = _id("1b100000", 3)
LABEL_LEISURE = _id("1b100000", 4)
LABEL_SAVINGS = _id("1b100000", 5)
LABEL_TRANSFER = _id("1b100000", 6)
LABEL_SUBSCRIPTIONS = _id("1b100000", 7)
LABELS = [
    (LABEL_SALARY, "Salary", "INCOME", "NONE"),
    (LABEL_HOUSING, "Housing", "EXPENSE", "NEED"),
    (LABEL_GROCERIES, "Groceries", "EXPENSE", "NEED"),
    (LABEL_LEISURE, "Leisure", "EXPENSE", "WANTS"),
    (LABEL_SAVINGS, "Savings", "EXCLUDED", "SAVINGS"),
    (LABEL_TRANSFER, "Transfer", "EXCLUDED", "NONE"),
    (LABEL_SUBSCRIPTIONS, "Subscriptions", "EXPENSE", "WANTS"),
]
OWN_LABELS = {str(label_id) for label_id, *_ in LABELS}
CREATED = "2026-01-02T10:00:00+01:00"

ENTITIES = [
    Entity(
        id=OLD_BANK,
        name="Altbank",
        natural_id=None,
        type=EntityType.FINANCIAL_INSTITUTION,
        origin=EntityOrigin.MANUAL,
        icon_url=None,
    ),
]
ACCOUNTS = [
    EntityAccount(
        id=EA_MAIN,
        entity_id=TR,
        created_at=datetime.fromisoformat(CREATED),
        name="Giro",
    ),
    EntityAccount(
        id=EA_SPOT,
        entity_id=BIN,
        created_at=datetime.fromisoformat(CREATED),
        name="Spot",
    ),
]


def tx_id(number: int) -> UUID:
    return _id("7a100000", number)


def _entity(entity_id):
    if entity_id == OLD_BANK:
        return ENTITIES[0]
    return portfolio._entity(entity_id)


_numbers = iter(range(1, 100000))
# (transaction number, label ids) of the labelled movements.
TX_LABELS: list[tuple[int, list[UUID]]] = []


def _account(entity_id, tx_type, name, amount, when, *, labels=(), **fields):
    number = next(_numbers)
    defaults = dict(
        ref=f"h{number}",
        currency="EUR",
        source=DataSource.REAL,
        fees=d("0"),
        retentions=d("0"),
    )
    if entity_id == TR:
        defaults["entity_account_id"] = EA_MAIN
    elif entity_id == BIN:
        defaults["entity_account_id"] = EA_SPOT
    defaults.update(fields)
    if isinstance(when, date) and not isinstance(when, datetime):
        when = datetime(when.year, when.month, when.day, 9, 30)
    elif isinstance(when, str):
        when = datetime.fromisoformat(when)
    if labels:
        TX_LABELS.append((number, list(labels)))
    return AccountTx(
        id=tx_id(number),
        name=name,
        amount=d(amount),
        type=tx_type,
        date=when,
        entity=_entity(entity_id),
        product_type=ProductType.ACCOUNT,
        **defaults,
    )


def _months(first: date, count: int, day: int | None = None) -> list[date]:
    days = []
    year, month = first.year, first.month
    for _ in range(count):
        days.append(date(year, month, day or first.day))
        month += 1
        if month > 12:
            year, month = year + 1, 1
    return days


def _every(first: date, step: int, until: date) -> list[date]:
    days = []
    day = first
    while day <= until:
        days.append(day)
        day += timedelta(days=step)
    return days


INFLOW, OUTFLOW, INTEREST, FEE = (
    TxType.INFLOW,
    TxType.OUTFLOW,
    TxType.INTEREST,
    TxType.FEE,
)

ACCOUNT_TXS: list[AccountTx] = []
_add = ACCOUNT_TXS.append

# A monthly salary with one larger month, labelled as salary except twice.
for index, day in enumerate(_months(date(2024, 12, 1), 24)):
    _add(
        _account(
            TR,
            INFLOW,
            f"Gehalt {day:%m/%Y}",
            "2650.00" if index == 11 else "2500.00",
            datetime(day.year, day.month, day.day, 8, 0),
            labels=() if index in (3, 7) else (LABEL_SALARY,),
            counterparty="ACME GmbH 4711",
            iban="DE02120300000000202051",
        )
    )
# Rent on the third, a few in lower case currency.
for index, day in enumerate(_months(date(2025, 1, 3), 23)):
    _add(
        _account(
            TR,
            OUTFLOW,
            "Miete",
            "-950",
            day,
            labels=(LABEL_HOUSING,),
            counterparty="Landlord Immobilien",
            currency="eur" if index % 5 == 0 else "EUR",
        )
    )
# Groceries every Saturday with variable amounts, a few also tagged as leisure.
for index, day in enumerate(_every(date(2026, 6, 6), 7, date(2026, 11, 14))):
    amount = ["-42.10", "-55.80", "-61.35", "-48.00", "-70.25", "-39.99"][index % 6]
    _add(
        _account(
            TR,
            OUTFLOW,
            f"REWE Markt {1000 + index}",
            amount,
            day,
            labels=(LABEL_GROCERIES, LABEL_LEISURE)
            if index % 4 == 0
            else (LABEL_GROCERIES,),
            counterparty=None,
        )
    )
# A gym every two weeks on the second entity.
for index, day in enumerate(_every(date(2026, 5, 4), 14, date(2026, 11, 9))):
    _add(
        _account(
            BIN,
            OUTFLOW,
            "FitX",
            "-24.90",
            day,
            labels=(LABEL_LEISURE,),
            counterparty="FitX Studio",
            currency="Eur" if index == 2 else "EUR",
        )
    )
# Insurance every quarter.
for day in [
    date(2025, 2, 15),
    date(2025, 5, 15),
    date(2025, 8, 14),
    date(2025, 11, 15),
    date(2026, 2, 16),
    date(2026, 5, 15),
    date(2026, 8, 15),
]:
    _add(
        _account(
            TR, OUTFLOW, "Allianz", "-120.00", day, counterparty="Allianz Versicherung"
        )
    )
# A tax once a year.
for day in [date(2024, 12, 10), date(2025, 12, 10)]:
    _add(_account(TR, OUTFLOW, "Kfz-Steuer", "-180", day, counterparty="Hauptzollamt"))
# Utilities every two months with small differences.
for day, amount in [
    (date(2026, 1, 20), "-80.00"),
    (date(2026, 3, 22), "-82.50"),
    (date(2026, 5, 22), "-79.10"),
    (date(2026, 7, 22), "-85.00"),
    (date(2026, 9, 21), "-81.00"),
    (date(2026, 11, 11), "-90.00"),
]:
    _add(_account(TR, OUTFLOW, "Abschlag", amount, day, counterparty="Stadtwerke"))
# The dentist twice a year, with accents.
for day in [date(2025, 6, 2), date(2025, 12, 1), date(2026, 6, 1)]:
    _add(
        _account(
            TR,
            OUTFLOW,
            "Prophylaxe",
            "-60",
            day,
            counterparty="Zahnärztin Dr. Müller-Lüdenscheidt",
        )
    )
# A club every four months.
for day in [
    date(2025, 7, 10),
    date(2025, 11, 10),
    date(2026, 3, 11),
    date(2026, 7, 10),
    date(2026, 11, 10),
]:
    _add(_account(TR, OUTFLOW, "Beitrag", "-35", day, counterparty="ＡＤＡＣ e.V."))
# A phone contract with two amounts two days apart: only the clusters are monthly.
for day in _months(date(2026, 3, 5), 9):
    _add(_account(TR, OUTFLOW, "Telekom", "-30.00", day, counterparty="Telekom"))
    _add(
        _account(
            TR,
            OUTFLOW,
            "Telekom",
            "-65.00",
            day + timedelta(days=2),
            counterparty="Telekom",
        )
    )
# A nursery with four labels on every payment: the labels tie, so their order is
# the order Python iterates the set of each payment's labels.
for day in _months(date(2026, 1, 6), 11):
    _add(
        _account(
            TR,
            OUTFLOW,
            "Kita",
            "-310",
            day,
            labels=(LABEL_SUBSCRIPTIONS, LABEL_HOUSING, LABEL_LEISURE, LABEL_GROCERIES),
            counterparty="Kita Sonnenschein",
        )
    )
# A subscription that stopped a year ago.
for day in _months(date(2025, 1, 15), 12):
    _add(
        _account(
            TR,
            OUTFLOW,
            "Netflix",
            "-12.99",
            day,
            labels=(LABEL_SUBSCRIPTIONS,),
            counterparty="NETFLIX.COM",
        )
    )
# A subscription the user ignores.
for day in _months(date(2026, 1, 28), 10):
    _add(
        _account(
            TR,
            OUTFLOW,
            "Spotify",
            "-9.99",
            day,
            labels=(LABEL_SUBSCRIPTIONS,),
            counterparty="Spotify AB",
        )
    )
# Irregular purchases.
for day, amount in [
    (date(2026, 2, 3), "-19.99"),
    (date(2026, 2, 27), "-120.00"),
    (date(2026, 5, 1), "-7.49"),
    (date(2026, 9, 30), "-45.00"),
    (date(2026, 10, 2), "-310.00"),
]:
    _add(
        _account(
            TR, OUTFLOW, "Amazon Marketplace", amount, day, counterparty="AMZN Mktp DE"
        )
    )
# Monthly transfers to savings, excluded from the cash flow, and one back.
for day in _months(date(2025, 6, 25), 17):
    _add(
        _account(
            TR,
            OUTFLOW,
            "Sparplan",
            "-200",
            day,
            labels=(LABEL_SAVINGS,),
            counterparty="Tagesgeld",
        )
    )
_add(
    _account(
        TR,
        INFLOW,
        "Entnahme",
        "150",
        date(2026, 8, 20),
        labels=(LABEL_SAVINGS,),
        counterparty="Tagesgeld",
    )
)
# Transfers between own accounts: excluded.
for day in _months(date(2026, 4, 12), 7):
    _add(
        _account(
            TR,
            OUTFLOW,
            "Umbuchung",
            "-300",
            day,
            labels=(LABEL_TRANSFER,),
            counterparty="Eigenes Konto",
        )
    )
# The cash legs of purchases, monthly: never counted.
for index, day in enumerate(_months(date(2026, 2, 16), 9)):
    _add(
        _account(
            TR,
            OUTFLOW,
            "Kauf ETF",
            "-150",
            day,
            counterparty="Trade Republic",
            linked_tx=f"inv{index}",
        )
    )
# A disabled entity's salary: never counted.
for day in _months(date(2026, 1, 1), 10):
    _add(
        _account(
            OLD_BANK,
            INFLOW,
            "Rente",
            "800",
            day,
            source=DataSource.MANUAL,
            counterparty="Rentenkasse",
        )
    )
# Interest with and without a net amount, and fees.
for day in _months(date(2026, 1, 31), 10, day=28):
    _add(
        _account(
            TR,
            INTEREST,
            "Zinsen",
            "12.40",
            day,
            retentions=d("3.27"),
            fees=d("0.10"),
            net_amount=d("9.03") if day.month % 2 else None,
        )
    )
for day in _months(date(2026, 1, 27), 10):
    _add(_account(TR, FEE, "Kontoführung", "-4.95", day, fees=d("4.95")))
# Names and counterparties for the normalization of keys.
for when, name, counterparty, amount in [
    ("2026-06-03T10:00:00+02:00", "Café Crème", "CAFÉ CRÈME № 7", "-4.20"),
    ("2026-06-10T10:00:00+02:00", "café crème", "Café Crème", "-3.80"),
    ("2026-07-04T10:00:00+02:00", "ﬁnanzamt", "ﬁnanzamt Köln-Süd", "-512.00"),
    ("2026-07-05T10:00:00+02:00", "Straße", "STRASSE GmbH & Co. KG", "-15.00"),
    ("2026-07-06T10:00:00+02:00", "Δελτα", "Δέλτα Ταβέρνα", "-27.50"),
    ("2026-07-07T10:00:00+02:00", "1234", "1234 / 5678 !!!", "-1.00"),
    ("2026-07-08T10:00:00+02:00", "Ⅻ Uhr", "", "-2.00"),
    (
        "2026-07-09T10:00:00+02:00",
        "  Viel   Leerraum  ",
        "  Viel\tLeerraum　Shop ",
        "-3.00",
    ),
    (
        "2026-07-10T10:00:00+02:00",
        "Lang",
        "Eine sehr lange Gegenpartei mit vielen Wörtern die nach sechzig Zeichen "
        "abgeschnitten wird",
        "-4.00",
    ),
    ("2026-07-11T10:00:00+02:00", "İstanbul", "İSTANBUL Kebap_Haus", "-9.00"),
    ("2026-07-12T10:00:00+02:00", "日本", "日本料理 さくら", "-31.00"),
    ("2026-07-13T23:59:59.999999+02:00", "Late", "Mitternacht", "-1.11"),
    ("2026-07-14T00:00:00", "Naive", "Ohne Zone", "-2.22"),
    ("2026-07-15T12:00:00Z", "Utc", "In UTC", "5.55"),
]:
    _add(
        _account(
            TR,
            OUTFLOW if amount.startswith("-") else INFLOW,
            name,
            amount,
            when,
            counterparty=counterparty,
        )
    )
# A refund and a gift: incoming without labels.
_add(
    _account(
        TR, INFLOW, "Erstattung", "35.20", date(2026, 9, 3), counterparty="AMZN Mktp DE"
    )
)
_add(_account(BIN, INFLOW, "Geschenk", "50", date(2026, 10, 24), counterparty="Oma"))
# One movement with three labels, one of them twice.
_add(
    _account(
        TR,
        OUTFLOW,
        "Urlaub",
        "-900",
        date(2026, 8, 1),
        labels=(LABEL_LEISURE, LABEL_GROCERIES, LABEL_HOUSING),
        counterparty="Reisebüro",
    )
)
# A dividend in USD once a year in December: every request whose range or
# movements include it needs a rate.
for day in [date(2024, 12, 2), date(2025, 12, 1)]:
    _add(
        _account(
            BTC,
            INFLOW,
            "Dividend",
            "100",
            day,
            counterparty="Dividend Corp",
            currency="USD",
        )
    )


def inv_id(number: int) -> UUID:
    return _id("7b100000", number)


def _investment(cls, number, entity_id, product, tx_type, name, amount, when, **fields):
    defaults = dict(ref=f"inv-h{number}", currency="EUR", source=DataSource.REAL)
    if entity_id == TR:
        defaults["entity_account_id"] = EA_MAIN
    defaults.update(fields)
    return cls(
        id=inv_id(number),
        name=name,
        amount=d(amount),
        type=tx_type,
        date=datetime.fromisoformat(when),
        entity=_entity(entity_id),
        product_type=product,
        **defaults,
    )


def _stock(number, tx_type, amount, when, **fields):
    return _investment(
        StockTx,
        number,
        TR,
        ProductType.STOCK_ETF,
        tx_type,
        "MSCI World",
        amount,
        when,
        isin="IE00B4L5Y983",
        ticker="EUNL",
        shares=d("1"),
        price=d(amount),
        fees=d("1"),
        **fields,
    )


INVESTMENT_TXS = [
    *[
        _stock(index, TxType.BUY, "150", f"{day.isoformat()}T10:00:00+01:00")
        for index, day in enumerate(_months(date(2026, 2, 16), 9), start=1)
    ],
    _stock(20, TxType.SELL, "400.50", "2026-08-03T10:00:00+02:00"),
    _stock(21, TxType.DIVIDEND, "12.30", "2026-07-03T10:00:00+02:00"),
    _investment(
        FundTx,
        22,
        TR,
        ProductType.FUND,
        TxType.SUBSCRIPTION,
        "Fonds",
        "250",
        "2026-06-15T00:00:00",
        isin="LU0000000001",
        price=d("25"),
        net_amount=d("250"),
        fees=d("0"),
    ),
    _investment(
        DepositTx,
        23,
        TR,
        ProductType.DEPOSIT,
        TxType.INVESTMENT,
        "Festgeld",
        "5000",
        "2026-06-20T00:00:00+02:00",
        fees=d("0"),
        retentions=d("0"),
        net_amount=d("1"),
    ),
    _investment(
        FactoringTx,
        24,
        TR,
        ProductType.FACTORING,
        TxType.INVESTMENT,
        "Invoice",
        "300",
        "2026-07-20T00:00:00+02:00",
        fees=d("0"),
        retentions=d("0"),
        net_amount=d("1"),
    ),
    _investment(
        FactoringTx,
        25,
        TR,
        ProductType.FACTORING,
        TxType.REPAYMENT,
        "Invoice",
        "310.25",
        "2026-09-20T00:00:00+02:00",
        fees=d("0"),
        retentions=d("0"),
        net_amount=d("1"),
    ),
    _investment(
        CryptoCurrencyTx,
        26,
        BIN,
        ProductType.CRYPTO,
        TxType.BUY,
        "Bitcoin",
        "75",
        "2026-10-01T12:00:00Z",
        symbol="BTC",
        currency_amount=d("0.001"),
        price=d("75000"),
        fees=d("0.5"),
        currency="eur",
    ),
    # Of a disabled entity: left out of the budget.
    _investment(
        FundTx,
        27,
        OLD_BANK,
        ProductType.FUND,
        TxType.SUBSCRIPTION,
        "Altfonds",
        "999",
        "2026-07-01T00:00:00+02:00",
        source=DataSource.MANUAL,
        price=d("9.99"),
        net_amount=d("999"),
        fees=d("0"),
    ),
]


def flow_id(number: int) -> UUID:
    return _id("f6100000", number)


def _flow(number, name, amount, flow_type, frequency, since, **fields):
    return PeriodicFlow(
        id=flow_id(number),
        name=name,
        amount=d(amount),
        currency=fields.pop("currency", "EUR"),
        flow_type=flow_type,
        frequency=frequency,
        category=fields.pop("category", None),
        enabled=fields.pop("enabled", True),
        since=since,
        until=fields.pop("until", None),
        icon=fields.pop("icon", None),
        **fields,
    )


EARNING, EXPENSE = FlowType.EARNING, FlowType.EXPENSE
PERIODIC_FLOWS = [
    _flow(
        1,
        "ACME",
        "2500",
        EARNING,
        FlowFrequency.MONTHLY,
        date(2024, 1, 1),
        label_id=LABEL_SALARY,
    ),
    _flow(
        2,
        "Landlord",
        "940",
        EXPENSE,
        FlowFrequency.MONTHLY,
        date(2025, 1, 3),
        label_id=LABEL_HOUSING,
    ),
    _flow(
        3, "Versicherung", "120", EXPENSE, FlowFrequency.QUARTERLY, date(2025, 2, 15)
    ),
    _flow(
        4,
        "Spotify",
        "9.99",
        EXPENSE,
        FlowFrequency.MONTHLY,
        date(2026, 1, 28),
        label_id=LABEL_SUBSCRIPTIONS,
    ),
    _flow(
        5,
        "Fitness",
        "24.90",
        EXPENSE,
        FlowFrequency.BIWEEKLY,
        date(2026, 5, 4),
        label_id=LABEL_LEISURE,
    ),
    _flow(
        6,
        "Lebensmittel",
        "60",
        EXPENSE,
        FlowFrequency.WEEKLY,
        date(2026, 1, 3),
        label_id=LABEL_GROCERIES,
    ),
    _flow(
        7,
        "Kaffee",
        "3.5",
        EXPENSE,
        FlowFrequency.DAILY,
        date(2026, 1, 1),
        label_id=LABEL_LEISURE,
    ),
    _flow(8, "Zeitung", "4.5", EXPENSE, FlowFrequency.SEMIMONTHLY, date(2026, 1, 1)),
    _flow(9, "Strom", "80", EXPENSE, FlowFrequency.EVERY_TWO_MONTHS, date(2026, 1, 20)),
    _flow(
        10, "Verein", "35", EXPENSE, FlowFrequency.EVERY_FOUR_MONTHS, date(2025, 7, 10)
    ),
    _flow(11, "Zahnarzt", "60", EXPENSE, FlowFrequency.SEMIANNUALLY, date(2025, 6, 2)),
    _flow(12, "Steuer", "180", EXPENSE, FlowFrequency.YEARLY, date(2024, 12, 10)),
    _flow(
        13,
        "Sparrate",
        "200",
        EXPENSE,
        FlowFrequency.MONTHLY,
        date(2025, 6, 25),
        label_id=LABEL_SAVINGS,
    ),
    _flow(
        14,
        "Pausiert",
        "50",
        EXPENSE,
        FlowFrequency.MONTHLY,
        date(2026, 1, 1),
        enabled=False,
    ),
    _flow(15, "Nebenjob", "300.333", EARNING, FlowFrequency.MONTHLY, date(2026, 3, 1)),
    _flow(16, "Null", "0", EXPENSE, FlowFrequency.MONTHLY, date(2026, 1, 1)),
    _flow(
        17,
        "Negativ",
        "-25",
        EXPENSE,
        FlowFrequency.MONTHLY,
        date(2026, 1, 1),
        label_id=LABEL_LEISURE,
    ),
    # A second flow that could track the rent: only one movement gets it.
    _flow(
        18, "Landlord Garage", "950", EXPENSE, FlowFrequency.MONTHLY, date(2025, 1, 3)
    ),
    _flow(19, "Telefon", "30", EXPENSE, FlowFrequency.MONTHLY, date(2026, 3, 5)),
    # The real estate flows (see below).
    _flow(
        30,
        "Hypothek",
        "1100",
        EXPENSE,
        FlowFrequency.MONTHLY,
        date(2020, 6, 1),
        label_id=LABEL_HOUSING,
    ),
    _flow(
        31,
        "Hausgeld",
        "250.50",
        EXPENSE,
        FlowFrequency.MONTHLY,
        date(2020, 6, 1),
        category="Haus",
    ),
    _flow(
        32,
        "Strom Wohnung",
        "55",
        EXPENSE,
        FlowFrequency.MONTHLY,
        date(2020, 6, 1),
        until=date(2030, 12, 31),
        max_amount=d("70"),
    ),
    _flow(
        33,
        "Mieteinnahme",
        "1200",
        EARNING,
        FlowFrequency.MONTHLY,
        date(2022, 1, 1),
        icon="home",
    ),
    _flow(
        34,
        "Altkredit",
        "500",
        EXPENSE,
        FlowFrequency.QUARTERLY,
        date(2021, 1, 15),
        enabled=False,
    ),
    _flow(
        35, "Eigenkredit", "321.09", EXPENSE, FlowFrequency.MONTHLY, date(2021, 3, 31)
    ),
    _flow(36, "Grundsteuer", "400", EXPENSE, FlowFrequency.YEARLY, date(2022, 2, 28)),
]

CONTRIBUTIONS = [
    (
        TR,
        [
            PeriodicContribution(
                id=_id("c3100000", 1),
                alias="ETF",
                target="IE00B4L5Y983",
                target_name="MSCI World",
                target_type=ContributionTargetType.STOCK_ETF,
                target_subtype=ContributionTargetSubtype.ETF,
                amount=d("150"),
                currency="EUR",
                since=date(2025, 1, 16),
                until=None,
                frequency=ContributionFrequency.MONTHLY,
                active=True,
                source=DataSource.REAL,
                entity_account_id=EA_MAIN,
            ),
            PeriodicContribution(
                id=_id("c3100000", 2),
                alias=None,
                target="BTC",
                target_name="Bitcoin",
                target_type=ContributionTargetType.CRYPTO,
                amount=d("25"),
                currency="EUR",
                since=date(2025, 1, 1),
                until=None,
                frequency=ContributionFrequency.WEEKLY,
                active=True,
                source=DataSource.REAL,
            ),
            PeriodicContribution(
                id=_id("c3100000", 3),
                alias="Pausiert",
                target="LU0000000001",
                target_name="Fonds",
                target_type=ContributionTargetType.FUND,
                amount=d("100"),
                currency="EUR",
                since=date(2025, 1, 1),
                until=None,
                frequency=ContributionFrequency.QUARTERLY,
                active=False,
                source=DataSource.REAL,
            ),
            PeriodicContribution(
                id=_id("c3100000", 4),
                alias="Jährlich",
                target="LU0000000002",
                target_name="Rente",
                target_type=ContributionTargetType.FUND,
                amount=d("1200"),
                currency="EUR",
                since=date(2025, 3, 1),
                until=None,
                frequency=ContributionFrequency.YEARLY,
                active=True,
                source=DataSource.REAL,
            ),
        ],
    ),
    (
        OLD_BANK,
        [
            PeriodicContribution(
                id=_id("c3100000", 5),
                alias="Alt",
                target="X",
                target_name="X",
                target_type=ContributionTargetType.FUND,
                amount=d("99"),
                currency="EUR",
                since=date(2025, 1, 1),
                until=None,
                frequency=ContributionFrequency.MONTHLY,
                active=True,
                source=DataSource.MANUAL,
            ),
        ],
    ),
]

# Movements the user chose to ignore: (id, key, type, currency, amount, created).
IGNORED = [
    (
        _id("1e100000", 1),
        "spotify ab",
        "OUTFLOW",
        "eur",
        "10.50",
        "2026-10-01T10:00:00+02:00",
    ),
    # Its amount is too far from the gym's.
    (
        _id("1e100000", 2),
        "fitx studio",
        "OUTFLOW",
        "EUR",
        "40",
        "2026-10-02T10:00:00+02:00",
    ),
    (
        _id("1e100000", 3),
        "nothing like this",
        "INFLOW",
        "EUR",
        "1",
        "2026-10-03T10:00:00+02:00",
    ),
    # Two entries for the same movement: the first one created wins.
    (
        _id("1e100000", 5),
        "telekom",
        "OUTFLOW",
        "EUR",
        "62",
        "2026-10-05T10:00:00+02:00",
    ),
    (
        _id("1e100000", 4),
        "telekom",
        "OUTFLOW",
        "EUR",
        "64",
        "2026-10-04T10:00:00+02:00",
    ),
]


# --- Real estate -----------------------------------------------------------

LOAN_CURRENT = _id("e1100000", 1)
LOAN_OLD = _id("e1100000", 2)


def _loan_position(number, when, loan):
    return GlobalPosition(
        id=_id("90100000", number),
        entity=_entity(TR),
        date=datetime.fromisoformat(when),
        products={ProductType.LOAN: Loans([loan])},
        source=DataSource.REAL,
        entity_account_id=EA_MAIN,
    )


OLD_LOAN = Loan(
    id=LOAN_OLD,
    type=LoanType.MORTGAGE,
    currency="EUR",
    current_installment=d("1050"),
    interest_rate=d("0.021"),
    loan_amount=d("200000"),
    creation=date(2019, 5, 31),
    maturity=date(2049, 5, 31),
    principal_outstanding=d("190000"),
)
CURRENT_LOAN = Loan(
    id=LOAN_CURRENT,
    type=LoanType.MORTGAGE,
    currency="EUR",
    current_installment=d("1123.45"),
    interest_rate=d("0.0285"),
    loan_amount=d("250000"),
    creation=date(2020, 5, 31),
    maturity=date(2050, 5, 31),
    principal_outstanding=d("201234.56"),
    interest_type=InterestType.MIXED,
    installment_frequency=InstallmentFrequency.BIMONTHLY,
    installment_interests=d("478.10"),
    fixed_interest_rate=d("0.0199"),
    euribor_rate=d("0.031"),
    fixed_years=10,
)
POSITIONS = [
    _loan_position(1, "2026-01-01T09:00:00+01:00", OLD_LOAN),
    _loan_position(2, "2026-11-01T09:00:00+01:00", CURRENT_LOAN),
]

RE_HOME = "c1000000-0000-4000-8000-000000000001"
RE_RENTED = "c1000000-0000-4000-8000-000000000002"
# The writer stores the creation through sqlite3's adapter, with a space.
RE_CREATED = "2026-01-05 10:00:00.123456+01:00"

REAL_ESTATE_ROWS = [
    (
        RE_HOME,
        "Wohnung Berlin",
        "EUR",
        "https://example.invalid/home.jpg",
        True,
        False,
        1,
        2,
        "Hauptstraße 1, Berlin",
        "1234-ABC",
        "2020-05-15",
        "300000",
        '[{"concept": "Notar", "amount": "4500.50", "description": "Notarkosten"}, '
        '{"concept": "Makler", "amount": "10000", "description": null}]',
        "350000",
        "0.02",
        '[{"date": "2023-01-01", "amount": "320000", "notes": "Gutachten", '
        '"market_value": true}, {"date": "2025-06-01", "amount": "345000.5", '
        '"notes": null, "market_value": false}]',
        None,
        RE_CREATED,
        "2026-02-01 11:00:00.500000+01:00",
    ),
    (
        RE_RENTED,
        "Ferienhaus Ostsee",
        "EUR",
        None,
        False,
        True,
        None,
        None,
        None,
        None,
        "2021-03-31",
        "180000.00",
        "[]",
        "210000",
        None,
        "[]",
        '{"marginal_tax_rate": "0.42", "vacancy_rate": "0.05", "amortizations": '
        '[{"concept": "Gebäude", "base_amount": "150000", "amount": "3000", '
        '"percentage": "0.02"}, {"concept": "Möbel", "base_amount": "20000", '
        '"amount": "2000", "percentage": "0.1"}]}',
        "2021-04-01 08:00:00+02:00",
        None,
    ),
]

# (real estate, flow, subtype, description, payload, linked loan hash)
REAL_ESTATE_FLOWS = [
    (RE_HOME, 30, "LOAN", "Hypothek", "{}", "current"),
    (RE_HOME, 31, "COST", "Hausgeld", '{"tax_deductible": true}', None),
    (RE_HOME, 32, "SUPPLY", "Strom", '{"tax_deductible": false}', None),
    (RE_RENTED, 33, "RENT", "Miete", "{}", None),
    (RE_RENTED, 34, "LOAN", "Alter Kredit", "{}", "old"),
    (
        RE_RENTED,
        35,
        "LOAN",
        "Eigenkredit",
        '{"type": "STANDARD", "loan_amount": "50000", "interest_rate": "0.035", '
        '"euribor_rate": null, "interest_type": "FIXED", "fixed_years": null, '
        '"fixed_interest_rate": null, "principal_outstanding": "41000.5", '
        '"monthly_interests": "120.75"}',
        None,
    ),
    (RE_RENTED, 36, "COST", "Grundsteuer", "{}", None),
]


# --- Templates ---------------------------------------------------------------


def template_id(number: int) -> str:
    return f"7e100000-0000-4000-8000-{number:012d}"


# (id, name, feature, type, fields, products)
TEMPLATES = [
    (
        template_id(1),
        "Konten Export",
        "POSITION",
        "EXPORT",
        '[{"field": "name", "name": "Kontoname"}, {"field": "total"}, '
        '{"field": "currency"}, {"field": "type", "default": "SAVINGS"}, '
        '{"field": "product_type"}, {"field": "entity"}]',
        '["ACCOUNT"]',
    ),
    (
        template_id(2),
        "Alle Positionen",
        "POSITION",
        "EXPORT",
        '[{"field": "name"}, {"field": "market_value"}, {"field": "isin"}, '
        '{"field": "type", "default": "ETF"}, {"field": "unknown_field"}, '
        '{"field": "active"}, {"field": "maturity"}, {"field": "fixed_years"}]',
        None,
    ),
    (
        template_id(3),
        "Bank CSV",
        "TRANSACTIONS",
        "IMPORT",
        '[{"field": "date", "name": "Buchungstag"}, {"field": "name", "name": '
        '"Verwendungszweck"}, {"field": "amount", "name": "Betrag"}, {"field": '
        '"currency", "default": "EUR"}, {"field": "fees"}, {"field": "type"}, '
        '{"field": "counterparty", "name": "Empfänger"}, {"field": "amount_in"}]',
        '["ACCOUNT"]',
    ),
    (
        template_id(4),
        "Depot CSV",
        "TRANSACTIONS",
        "IMPORT",
        '[{"field": "name"}, {"field": "isin"}, {"field": "ticker"}, '
        '{"field": "shares"}, {"field": "fees", "default": "1.5"}, '
        '{"field": "type", "default": "BUY"}, {"field": "fund_type"}, '
        '{"field": "equity_type"}]',
        '["STOCK_ETF", "FUND", "NOT_A_PRODUCT"]',
    ),
    (
        template_id(5),
        "Sparpläne",
        "AUTO_CONTRIBUTIONS",
        "IMPORT",
        '[{"field": "target"}, {"field": "frequency", "default": "MONTHLY"}, '
        '{"field": "active", "default": true}, {"field": "since"}, '
        '{"name": "no field"}, {"field": "amount", "default": 0}]',
        "[]",
    ),
    (
        template_id(6),
        "Historie",
        "HISTORIC",
        "EXPORT",
        '[{"field": "name"}, {"field": "product_type"}, {"field": "state"}, '
        '{"field": "maturity"}, {"field": "business_type"}]',
        '["REAL_ESTATE_CF"]',
    ),
    (
        template_id(7),
        "Leer",
        "TRANSACTIONS",
        "EXPORT",
        "",
        "not json",
    ),
    (
        template_id(8),
        "Kein JSON",
        "TRANSACTIONS",
        "IMPORT",
        "not json",
        '"ACCOUNT"',
    ),
    (
        template_id(9),
        "Krypto",
        "POSITION",
        "EXPORT",
        '[{"field": "symbol"}, {"field": "amount"}, {"field": "wallet_name", '
        '"name": "Wallet"}, {"field": "product_type"}]',
        '["CRYPTO", "CRYPTO"]',
    ),
    # Fields several products define differently: the first product of the field
    # matrix gives the default (ACCOUNT for `type`) and the alternatives. Python
    # took them in hash order before the order was fixed.
    (
        template_id(10),
        "Alles importieren",
        "POSITION",
        "IMPORT",
        '[{"field": "type"}, {"field": "name"}, {"field": "isin"}, '
        '{"field": "currency", "default": ""}, {"field": "interest_rate"}]',
        None,
    ),
    (
        template_id(11),
        "Fonds zuerst",
        "TRANSACTIONS",
        "IMPORT",
        '[{"field": "type"}, {"field": "name"}, {"field": "isin"}]',
        '["FUND_PORTFOLIO", "FUND", "STOCK_ETF"]',
    ),
]

MCP_CONFIG = McpConfig(
    enabled=True,
    read_only=False,
    # A placeholder, not a secret.
    token="fixture-mcp-token",
    category_access={
        McpToolCategory.POSITIONS: McpCategoryAccess(
            read_enabled=True, write_enabled=False
        ),
        McpToolCategory.CRYPTO: McpCategoryAccess(
            read_enabled=False, write_enabled=False
        ),
        McpToolCategory.BUDGET: McpCategoryAccess(),
    },
)


async def fill(client):
    entities = EntitySQLRepository(client)
    for entity in ENTITIES:
        await entities.insert(entity)
    accounts = EntityAccountRepository(client)
    for account in ACCOUNTS:
        await accounts.create(account)
    await TransactionSQLRepository(client).save(
        Transactions(investment=INVESTMENT_TXS, account=ACCOUNT_TXS)
    )
    async with client.tx() as cursor:
        for label_id, name, category, subcategory in LABELS:
            await cursor.execute(
                "INSERT INTO labels (id, key, name, description, color, icon, "
                "category, subcategory, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
                (
                    str(label_id),
                    None,
                    name,
                    None,
                    None,
                    None,
                    category,
                    subcategory,
                    CREATED,
                ),
            )
        for number, label_ids in TX_LABELS:
            for label_id in label_ids:
                await cursor.execute(
                    "INSERT INTO account_transaction_labels (tx_id, label_id, "
                    "origin, rule_id, provider, confidence, created_at) "
                    "VALUES (?, ?, ?, ?, ?, ?, ?)",
                    (
                        str(tx_id(number)),
                        str(label_id),
                        "MANUAL",
                        None,
                        None,
                        None,
                        CREATED,
                    ),
                )
        for row in IGNORED:
            await cursor.execute(
                "INSERT INTO ignored_recurring_movements (id, key, type, currency, "
                "amount, created_at) VALUES (?, ?, ?, ?, ?, ?)",
                (str(row[0]), *row[1:]),
            )
    contributions = AutoContributionsSQLRepository(client)
    for entity_id, periodic in CONTRIBUTIONS:
        await contributions.save(
            entity_id, AutoContributions(periodic=periodic), periodic[0].source
        )
    periodic_flows = PeriodicFlowRepository(client)
    for flow in PERIODIC_FLOWS:
        await periodic_flows.save(flow)

    positions = PositionSQLRepository(client)
    for position in POSITIONS:
        await positions.save(position)
    hashes = {
        "current": CURRENT_LOAN.compute_hash(str(TR)),
        "old": OLD_LOAN.compute_hash(str(TR)),
    }
    async with client.tx() as cursor:
        for row in REAL_ESTATE_ROWS:
            await cursor.execute(INSERT_REAL_ESTATE, row)
        for real_estate, flow, subtype, description, payload, link in REAL_ESTATE_FLOWS:
            await cursor.execute(
                INSERT_REAL_ESTATE_FLOW,
                (
                    real_estate,
                    str(flow_id(flow)),
                    subtype,
                    description,
                    payload,
                    hashes[link] if link else None,
                ),
            )
        for row in TEMPLATES:
            await cursor.execute(INSERT_TEMPLATE, (*row, CREATED, CREATED))

    await McpConfigRepository(client).save(MCP_CONFIG)
    integrations = ExternalIntegrationRepository(client)
    await integrations.activate(ExternalIntegrationId.OPENAI, {"api_key": "fixture"})
    await integrations.activate(
        ExternalIntegrationId.OPENROUTER, {"api_key": "fixture"}
    )
    await integrations.expire(ExternalIntegrationId.OPENROUTER)
    await integrations.activate(ExternalIntegrationId.CLAUDE_AGENT, {})
    await integrations.activate(ExternalIntegrationId.LOCAL_MODELS, {"cli_path": ""})


INSERT_REAL_ESTATE = (
    "INSERT INTO real_estate (id, name, currency, photo_url, is_residence, is_rented, "
    "bathrooms, bedrooms, address, cadastral_reference, purchase_date, purchase_price, "
    "purchase_expenses, estimated_market_value, annual_appreciation, valuations, "
    "rental_data, created_at, updated_at) "
    "VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"
)
INSERT_REAL_ESTATE_FLOW = (
    "INSERT INTO real_estate_flows (real_estate_id, periodic_flow_id, flow_subtype, "
    "description, payload, extra_reference) VALUES (?, ?, ?, ?, ?, ?)"
)
INSERT_TEMPLATE = (
    "INSERT INTO templates (id, name, feature, type, fields, products, created_at, "
    "updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)"
)

TABLES = {
    "entities": (),
    "entity_accounts": (),
    "account_transactions": ("created_at",),
    "investment_transactions": ("created_at",),
    "labels": (),
    "account_transaction_labels": (),
    "ignored_recurring_movements": (),
    "periodic_contributions": ("created_at",),
    "periodic_flows": (),
    "global_positions": (),
    "loan_positions": (),
    "real_estate": (),
    "real_estate_flows": (),
    "templates": (),
    "mcp_config": ("updated_at",),
    "external_integrations": (),
}


def _normalize(connection, table, columns, rows):
    """The migrations seed labels with new ids; compare only the scenario's own."""
    if table == "labels":
        index = columns.index("id")
        return [row for row in rows if row[index] in OWN_LABELS]
    return rows


HOUSEHOLD = Scenario("household", fill, TABLES, _normalize)


# --- The invalid database ----------------------------------------------------

INVALID_REAL_ESTATE = "c1000000-0000-4000-8000-000000000009"


async def fill_invalid(client):
    async with client.tx() as cursor:
        # A valuation date pydantic reads from a datetime at midnight.
        await cursor.execute(
            INSERT_REAL_ESTATE,
            (
                INVALID_REAL_ESTATE,
                "Odd",
                "EUR",
                None,
                1,
                0,
                None,
                None,
                None,
                None,
                "2020-01-01",
                "1",
                "[]",
                "1",
                None,
                '[{"date": "2023-01-01T00:00:00", "amount": "1"}]',
                None,
                RE_CREATED,
                None,
            ),
        )
        # An import template whose field name is not a string.
        await cursor.execute(
            INSERT_TEMPLATE,
            (
                template_id(90),
                "Odd",
                "TRANSACTIONS",
                "IMPORT",
                '[{"field": 5}]',
                None,
                CREATED,
                CREATED,
            ),
        )
        await cursor.execute(
            "INSERT INTO templates (id, name, feature, type, fields, products, "
            "created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            (
                template_id(91),
                "Fine",
                "POSITION",
                "EXPORT",
                '[{"field": "name"}]',
                None,
                CREATED,
                CREATED,
            ),
        )
        # A category access pydantic reads from a number.
        await cursor.execute(
            "INSERT INTO mcp_config (id, enabled, allow_writes, token, updated_at, "
            "category_access) VALUES (1, 1, 0, NULL, ?, ?)",
            (CREATED, '{"positions": {"read_enabled": 1}}'),
        )
        # A payload that is not an object.
        await cursor.execute(
            "UPDATE external_integrations SET status = 'ON', payload = ? WHERE id = ?",
            ("[1]", ExternalIntegrationId.OPENAI.value),
        )
        # A movement type in lower case.
        await cursor.execute(
            "INSERT INTO ignored_recurring_movements (id, key, type, currency, amount, "
            "created_at) VALUES (?, ?, ?, ?, ?, ?)",
            (str(_id("1e100000", 9)), "x", "outflow", "EUR", "1", CREATED),
        )


INVALID_TABLES = {
    "real_estate": (),
    "templates": (),
    "mcp_config": (),
    "external_integrations": (),
    "ignored_recurring_movements": (),
}

HOUSEHOLD_INVALID = Scenario("household_invalid", fill_invalid, INVALID_TABLES)
