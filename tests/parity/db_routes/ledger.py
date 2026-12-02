# SPDX-License-Identifier: AGPL-3.0-only
"""The ledger of the portfolio databases: transactions, the history of finished
investments, transaction labels and the payments that become money events.

The portfolio scenario (portfolio.py) calls fill() after its own data, so that the
transactions, the history and the events share its entities, accounts and
positions: transactions of every product type the repository writes, on accounts
that exist, on a deleted account and without an account, of a disabled entity
both real and manual, with labels of every origin, transfer pairs, the cash leg of
a purchase, and names, counterparties and ISINs for the search (accents, `ß`, the
characters GLOB and LIKE treat specially); finished factoring and real estate
crowdfunding investments with their transactions; and contributions, periodic and
pending flows that fall on the same days as the maturities of the portfolio.

fill_invalid() adds to the invalid portfolio database one transaction and one
history entry per entity, each with one value Python reads differently or fails
on, so that a query for one entity finds exactly one of them.
"""

from datetime import date, datetime
from uuid import UUID

from db_routes import portfolio
from domain.auto_contributions import (
    AutoContributions,
    ContributionFrequency,
    ContributionTargetSubtype,
    ContributionTargetType,
    PeriodicContribution,
)
from domain.earnings_expenses import (
    FlowFrequency,
    FlowStatus,
    FlowType,
    PendingFlow,
    PeriodicFlow,
)
from domain.entity import Entity, EntityOrigin, EntityType
from domain.fetch_record import DataSource
from domain.global_position import EquityType, FundType, ProductType
from domain.historic import FactoringEntry, RealEstateCFEntry
from domain.transactions import (
    AccountTx,
    CryptoCurrencyTx,
    DepositTx,
    FactoringTx,
    FundPortfolioTx,
    FundTx,
    RealEstateCFTx,
    StockTx,
    Transactions,
    TxType,
)
from infrastructure.repository.auto_contributions.auto_contributions_repository import (
    AutoContributionsSQLRepository,
)
from infrastructure.repository.earnings_expenses.pending_flow_repository import (
    PendingFlowRepository,
)
from infrastructure.repository.earnings_expenses.periodic_flow_repository import (
    PeriodicFlowRepository,
)
from infrastructure.repository.historic.historic_repository import (
    HistoricSQLRepository,
)
from infrastructure.repository.transaction.transaction_repository import (
    TransactionSQLRepository,
)

d = portfolio.d
TR = portfolio.TR
BIN = portfolio.BIN
EXT_UNLINKED = portfolio.EXT_UNLINKED
EXT_NEVER = portfolio.EXT_NEVER  # disabled: its link never completed
MANUAL_BANK = portfolio.MANUAL_BANK
EA_TR_MAIN = portfolio.EA_TR_MAIN
EA_TR_SECOND = portfolio.EA_TR_SECOND
EA_TR_DELETED = portfolio.EA_TR_DELETED
EA_BINANCE = portfolio.EA_BINANCE

# The time labels and pairs are stored with; the labels of one transaction are
# ordered by it, then by the label id.
CREATED = "2026-03-10T10:00:00+01:00"


def _id(prefix: str, number: int) -> UUID:
    return UUID(f"{prefix}-0000-4000-8000-{number:012d}")


def tx_id(number: int) -> UUID:
    return _id("7a000000", number)


def entry_id(number: int) -> UUID:
    return _id("4e000000", number)


LABEL_FOOD = _id("1b000000", 1)
LABEL_SALARY = _id("1b000000", 2)
LABEL_UNUSED = _id("1b000000", 3)
LABELS = [
    (LABEL_FOOD, "Food"),
    (LABEL_SALARY, "Salary"),
    (LABEL_UNUSED, "Unused"),
]
RULE = _id("1c000000", 1)


def _entity(entity_id):
    return portfolio._entity(entity_id)


def _account(number, entity_id, tx_type, name, amount, when, **fields):
    defaults = dict(
        ref=f"a{number}",
        currency="EUR",
        source=DataSource.REAL,
        fees=d("0"),
        retentions=d("0"),
    )
    defaults.update(fields)
    return AccountTx(
        id=tx_id(number),
        name=name,
        amount=d(amount),
        type=tx_type,
        date=datetime.fromisoformat(when),
        entity=_entity(entity_id),
        product_type=ProductType.ACCOUNT,
        **defaults,
    )


def _investment(cls, number, entity_id, product, tx_type, name, amount, when, **fields):
    defaults = dict(ref=f"i{number}", currency="EUR", source=DataSource.REAL)
    defaults.update(fields)
    return cls(
        id=tx_id(number),
        name=name,
        amount=d(amount),
        type=tx_type,
        date=datetime.fromisoformat(when),
        entity=_entity(entity_id),
        product_type=product,
        **defaults,
    )


ACCOUNT_TXS = [
    _account(
        1,
        TR,
        TxType.INFLOW,
        "Gehalt März",
        "2500",
        "2026-03-01T09:00:00+01:00",
        entity_account_id=EA_TR_MAIN,
        counterparty="ACME GmbH",
        iban="DE89370400440532013000",
    ),
    _account(
        2,
        TR,
        TxType.OUTFLOW,
        "Café Müller",
        "-4.50",
        "2026-03-02T12:30:00.250000+01:00",
        entity_account_id=EA_TR_MAIN,
        counterparty="Café Müller",
    ),
    _account(
        3,
        TR,
        TxType.INTEREST,
        "Zinsen",
        "1.23",
        "2026-03-31T00:00:00",
        entity_account_id=EA_TR_SECOND,
        interest_rate=d("0.02"),
        avg_balance=d("615.5"),
        net_amount=d("1.01"),
        retentions=d("0.22"),
        labels_locked=True,
    ),
    _account(
        4,
        TR,
        TxType.OUTFLOW,
        "Old account",
        "-10",
        "2026-03-05T10:00:00+01:00",
        entity_account_id=EA_TR_DELETED,
    ),
    _account(
        5,
        MANUAL_BANK,
        TxType.FEE,
        "Kontoführung",
        "-5",
        "2026-02-28T00:00:00+01:00",
        source=DataSource.MANUAL,
        fees=d("5"),
    ),
    _account(
        6,
        MANUAL_BANK,
        TxType.INFLOW,
        "Transfer from TR",
        "100",
        "2026-03-06T08:00:00+01:00",
        source=DataSource.MANUAL,
        counterparty="Trade Republic",
    ),
    _account(
        7,
        TR,
        TxType.OUTFLOW,
        "Transfer to Bänk",
        "-100",
        "2026-03-06T08:00:00+01:00",
        entity_account_id=EA_TR_MAIN,
    ),
    _account(
        8,
        EXT_NEVER,
        TxType.INFLOW,
        "Disabled real",
        "50",
        "2026-03-07T00:00:00+01:00",
    ),
    _account(
        9,
        EXT_NEVER,
        TxType.INFLOW,
        "Disabled manual",
        "60",
        "2026-03-07T00:00:01+01:00",
        source=DataSource.MANUAL,
    ),
    _account(
        10,
        TR,
        TxType.OUTFLOW,
        "Kauf SAP",
        "-1206.50",
        "2026-03-04T09:00:00+01:00",
        entity_account_id=EA_TR_MAIN,
        linked_tx="i20",
    ),
    _account(
        11,
        BIN,
        TxType.OUTFLOW,
        "Price? [special] *100%_off",
        "-19.99",
        "2026-03-08T23:59:59.999999+00:00",
        entity_account_id=EA_BINANCE,
        counterparty="Zürich_Ver%sicherung\\AG",
        currency="USD",
    ),
    _account(
        12,
        TR,
        TxType.INFLOW,
        "Straße 1",
        "7.5",
        "2026-03-09T00:00:00+01:00",
        entity_account_id=EA_TR_MAIN,
        counterparty="STRASSE AG",
    ),
    _account(
        13,
        TR,
        TxType.OUTFLOW,
        "ÉLAN Ñandú",
        "-3",
        "2026-03-09T00:00:00",
        entity_account_id=EA_TR_SECOND,
        counterparty=None,
        iban="",
    ),
]

INVESTMENT_TXS = [
    _investment(
        StockTx,
        20,
        TR,
        ProductType.STOCK_ETF,
        TxType.BUY,
        "SAP SE",
        "1205",
        "2026-03-04T09:00:00+01:00",
        entity_account_id=EA_TR_MAIN,
        isin="DE0007164600",
        ticker="SAP",
        market="XETRA",
        shares=d("10"),
        price=d("120.5"),
        net_amount=d("1206.5"),
        fees=d("1.5"),
        order_date=datetime.fromisoformat("2026-03-04T08:59:00+01:00"),
        equity_type=EquityType.STOCK,
    ),
    _investment(
        StockTx,
        21,
        TR,
        ProductType.STOCK_ETF,
        TxType.SPLIT,
        "iShares Core MSCI World",
        "0",
        "2026-03-03T00:00:00",
        entity_account_id=EA_TR_SECOND,
        isin="IE00B4L5Y983",
        ticker=None,
        market=None,
        shares=None,
        price=d("0"),
        fees=d("0"),
        equity_type=EquityType.ETF,
        split_ratio=d("2"),
    ),
    _investment(
        StockTx,
        22,
        TR,
        ProductType.STOCK_ETF,
        TxType.DIVIDEND,
        "Allianz Dividende",
        "11.40",
        "2026-03-03T00:00:00+01:00",
        entity_account_id=EA_TR_MAIN,
        isin="DE0008404005",
        ticker="ALV",
        shares=d("1E+1"),
        price=d("1.14"),
        fees=d("0"),
        retentions=d("3.01"),
        linked_tx="a1",
    ),
    _investment(
        CryptoCurrencyTx,
        23,
        BIN,
        ProductType.CRYPTO,
        TxType.BUY,
        "Ethereum",
        "1250",
        "2026-03-02T15:00:00Z",
        entity_account_id=EA_BINANCE,
        symbol="ETH",
        currency_amount=d("0.5"),
        price=d("2500"),
        fees=d("1"),
        contract_address="0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2",
        currency="USD",
    ),
    _investment(
        CryptoCurrencyTx,
        24,
        BIN,
        ProductType.CRYPTO,
        TxType.SELL,
        "Bitcoin",
        "6000.123456789",
        "2026-03-01T00:00:00+05:30",
        entity_account_id=EA_BINANCE,
        symbol="BTC",
        currency_amount=d("0.1"),
        price=d("60001.23456789"),
        fees=d("0.5"),
        net_amount=d("5999.623456789"),
        retentions=d("0.1"),
        order_date=datetime.fromisoformat("2026-02-28T23:00:00+05:30"),
        currency="USD",
    ),
    _investment(
        FundTx,
        25,
        TR,
        ProductType.FUND,
        TxType.BUY,
        "Vanguard FTSE All-World",
        "350",
        "2026-03-05T00:00:00+01:00",
        entity_account_id=EA_TR_MAIN,
        isin="IE00B3RBWM25",
        market="LU",
        shares=d("3.5"),
        price=d("100"),
        net_amount=d("350"),
        fees=d("0"),
        order_date=datetime.fromisoformat("2026-03-04T00:00:00"),
        fund_type=FundType.MUTUAL_FUND,
    ),
    _investment(
        FundTx,
        26,
        MANUAL_BANK,
        ProductType.FUND,
        TxType.SELL,
        "Pension plan",
        "99.99",
        "2026-03-05T00:00:00+01:00",
        source=DataSource.MANUAL,
        isin=None,
        price=d("9.999"),
        net_amount=d("99.99"),
        fees=d("0.01"),
        retentions=d("0"),
        fund_type=FundType.PENSION_FUND,
        split_ratio=d("0.5"),
    ),
    _investment(
        FundPortfolioTx,
        27,
        MANUAL_BANK,
        ProductType.FUND_PORTFOLIO,
        TxType.INVESTMENT,
        "Robo Growth",
        "1000",
        "2026-02-01T00:00:00+01:00",
        source=DataSource.MANUAL,
        portfolio_name="Growth",
        iban="ES9121000418450200051332",
        fees=d("2"),
    ),
    _investment(
        FactoringTx,
        28,
        EXT_UNLINKED,
        ProductType.FACTORING,
        TxType.INVESTMENT,
        "Invoice A",
        "500",
        "2026-06-01T10:00:00+02:00",
        net_amount=d("500"),
        fees=d("0"),
        retentions=d("0"),
    ),
    _investment(
        FactoringTx,
        29,
        EXT_UNLINKED,
        ProductType.FACTORING,
        TxType.REPAYMENT,
        "Invoice A",
        "540",
        "2026-10-01T10:00:00+02:00",
        net_amount=d("530.4"),
        fees=d("2"),
        retentions=d("7.6"),
    ),
    _investment(
        RealEstateCFTx,
        30,
        EXT_UNLINKED,
        ProductType.REAL_ESTATE_CF,
        TxType.INVESTMENT,
        "Flats",
        "1000",
        "2025-01-01T00:00:00+01:00",
        net_amount=d("1000"),
        fees=d("0"),
        retentions=d("0"),
    ),
    _investment(
        RealEstateCFTx,
        31,
        EXT_UNLINKED,
        ProductType.REAL_ESTATE_CF,
        TxType.INTEREST,
        "Flats",
        "50",
        "2026-01-01T00:00:00+01:00",
        net_amount=d("40.5"),
        fees=d("0"),
        retentions=d("9.5"),
    ),
    _investment(
        DepositTx,
        32,
        MANUAL_BANK,
        ProductType.DEPOSIT,
        TxType.INVESTMENT,
        "Festgeld",
        "10000",
        "2026-02-01T00:00:00+01:00",
        source=DataSource.MANUAL,
        net_amount=d("10000"),
        fees=d("0"),
        retentions=d("0"),
    ),
    _investment(
        StockTx,
        33,
        EXT_NEVER,
        ProductType.STOCK_ETF,
        TxType.BUY,
        "Disabled stock",
        "1",
        "2026-03-07T00:00:00+01:00",
        isin="US0378331005",
        price=d("1"),
        fees=d("0"),
    ),
    _investment(
        StockTx,
        34,
        EXT_NEVER,
        ProductType.STOCK_ETF,
        TxType.BUY,
        "Disabled manual stock",
        "2",
        "2026-03-07T00:00:00+01:00",
        source=DataSource.MANUAL,
        price=d("2"),
        fees=d("0"),
    ),
    _investment(
        StockTx,
        35,
        TR,
        ProductType.STOCK_ETF,
        TxType.SELL,
        "Old account stock",
        "3",
        "2026-03-07T00:00:00+01:00",
        entity_account_id=EA_TR_DELETED,
        price=d("3"),
        fees=d("0"),
    ),
]


def _historic(cls, number, entity_id, product, name, invested, last_invest, **fields):
    defaults = dict(
        repaid=None,
        returned=None,
        currency="EUR",
        last_tx_date=datetime.fromisoformat(last_invest),
        effective_maturity=None,
        net_return=None,
        fees=None,
        retentions=None,
        interests=None,
        state=None,
        related_txs=[],
    )
    defaults.update(fields)
    return cls(
        id=entry_id(number),
        name=name,
        invested=d(invested),
        last_invest_date=datetime.fromisoformat(last_invest),
        entity=_entity(entity_id),
        product_type=product,
        **defaults,
    )


def _related(*numbers):
    return [tx for tx in INVESTMENT_TXS if tx.id in {tx_id(n) for n in numbers}]


HISTORIC = [
    _historic(
        FactoringEntry,
        1,
        EXT_UNLINKED,
        ProductType.FACTORING,
        "Invoice A",
        "500",
        "2026-06-01T10:00:00+02:00",
        repaid=d("500"),
        returned=d("540"),
        last_tx_date=datetime.fromisoformat("2026-10-01T10:00:00+02:00"),
        effective_maturity=datetime.fromisoformat("2026-10-01T00:00:00"),
        net_return=d("30.4"),
        fees=d("2"),
        retentions=d("7.6"),
        interests=d("40"),
        state="COMPLETED",
        interest_rate=d("0.08"),
        gross_interest_rate=d("0.1"),
        maturity=date(2026, 10, 1),
        type="INVOICE",
        related_txs=_related(28, 29),
    ),
    _historic(
        RealEstateCFEntry,
        2,
        EXT_UNLINKED,
        ProductType.REAL_ESTATE_CF,
        "Flats",
        "1000",
        "2025-01-01T00:00:00+01:00",
        interest_rate=d("0.1"),
        maturity=date(2026, 6, 30),
        extended_maturity=date(2027, 6, 30),
        type="LENDING",
        business_type="RESIDENTIAL",
        related_txs=_related(30, 31),
    ),
    _historic(
        FactoringEntry,
        3,
        MANUAL_BANK,
        ProductType.FACTORING,
        "Manual invoice",
        "250.5",
        "2025-06-15T12:00:00",
        effective_maturity=datetime.fromisoformat("2025-12-31T00:00:00+01:00"),
        interests=d("12.25"),
        state="COMPLETED",
        interest_rate=d("0.0975"),
        gross_interest_rate=d("0.11"),
        maturity=date(2025, 12, 31),
        type="INVOICE",
        source=DataSource.MANUAL,
        manual_key="manual-invoice-1",
    ),
    _historic(
        RealEstateCFEntry,
        4,
        TR,
        ProductType.REAL_ESTATE_CF,
        "Office tower",
        "3000",
        "2024-02-29T00:00:00+01:00",
        effective_maturity=datetime.fromisoformat("2027-01-01T00:00:00"),
        returned=d("3300.5"),
        interest_rate=d("0.11"),
        maturity=date(2027, 1, 1),
        extended_maturity=None,
        type="EQUITY",
        business_type="COMMERCIAL",
        entity_account_id=EA_TR_MAIN,
    ),
    _historic(
        FactoringEntry,
        5,
        TR,
        ProductType.FACTORING,
        "Deleted account invoice",
        "75",
        "2025-03-03T00:00:00+01:00",
        effective_maturity=datetime.fromisoformat("2025-04-01T00:00:00"),
        interest_rate=d("0.05"),
        gross_interest_rate=d("0.06"),
        maturity=date(2025, 4, 1),
        type="INVOICE",
        entity_account_id=EA_TR_DELETED,
    ),
    _historic(
        FactoringEntry,
        6,
        EXT_NEVER,
        ProductType.FACTORING,
        "Disabled invoice",
        "80",
        "2025-03-04T00:00:00+01:00",
        effective_maturity=datetime.fromisoformat("2025-04-02T00:00:00"),
        interest_rate=d("0.05"),
        gross_interest_rate=d("0.06"),
        maturity=date(2025, 4, 2),
        type="INVOICE",
    ),
    _historic(
        FactoringEntry,
        7,
        BIN,
        ProductType.FACTORING,
        "Defaulted invoice",
        "99.9",
        "2023-11-30T23:59:59.5+01:00",
        effective_maturity=datetime.fromisoformat("2024-05-05T00:00:00"),
        repaid=d("10"),
        net_return=d("-89.9"),
        state="DEFAULTED",
        interest_rate=d("0.15"),
        gross_interest_rate=d("0.2"),
        maturity=date(2024, 5, 5),
        type="INVOICE",
    ),
]

CONTRIBUTIONS = [
    (
        TR,
        DataSource.REAL,
        [
            PeriodicContribution(
                id=_id("c3000000", 1),
                alias=None,
                target="IE00B4L5Y983",
                target_name="iShares Core MSCI World",
                target_type=ContributionTargetType.STOCK_ETF,
                target_subtype=ContributionTargetSubtype.ETF,
                amount=d("150"),
                currency="EUR",
                since=date(2026, 1, 15),
                until=None,
                frequency=ContributionFrequency.MONTHLY,
                active=True,
                source=DataSource.REAL,
                entity_account_id=EA_TR_MAIN,
            ),
            PeriodicContribution(
                id=_id("c3000000", 2),
                alias="Sparplan",
                target="IE00B3RBWM25",
                target_name="Vanguard",
                target_type=ContributionTargetType.FUND,
                amount=d("25.5"),
                currency="EUR",
                since=date(2026, 11, 18),
                until=date(2027, 1, 15),
                frequency=ContributionFrequency.WEEKLY,
                active=True,
                source=DataSource.REAL,
            ),
            PeriodicContribution(
                id=_id("c3000000", 3),
                alias="",
                target="BTC",
                target_name="",
                target_type=ContributionTargetType.CRYPTO,
                amount=d("10"),
                currency="EUR",
                since=date(2025, 12, 31),
                until=None,
                frequency=ContributionFrequency.BIMONTHLY,
                active=True,
                source=DataSource.REAL,
            ),
        ],
    ),
    (
        EXT_NEVER,
        DataSource.REAL,
        [
            PeriodicContribution(
                id=_id("c3000000", 4),
                alias="Disabled",
                target="X",
                target_name="X",
                target_type=ContributionTargetType.FUND,
                amount=d("1"),
                currency="EUR",
                since=date(2026, 1, 1),
                until=None,
                frequency=ContributionFrequency.MONTHLY,
                active=True,
                source=DataSource.REAL,
            ),
        ],
    ),
]


def _periodic(number, name, amount, flow_type, frequency, since, **fields):
    return PeriodicFlow(
        id=_id("f6000000", number),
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


PERIODIC_FLOWS = [
    _periodic(
        1,
        "Miete",
        "950",
        FlowType.EXPENSE,
        FlowFrequency.MONTHLY,
        date(2025, 1, 15),
        icon="home",
    ),
    _periodic(
        2,
        "Gehalt",
        "2500",
        FlowType.EARNING,
        FlowFrequency.MONTHLY,
        date(2025, 1, 15),
    ),
    _periodic(
        3,
        "Versicherung",
        "120.004",
        FlowType.EXPENSE,
        FlowFrequency.SEMIANNUALLY,
        date(2026, 7, 1),
    ),
    _periodic(
        4,
        "Zeitung",
        "0",
        FlowType.EXPENSE,
        FlowFrequency.SEMIMONTHLY,
        date(2026, 11, 1),
        until=date(2026, 12, 31),
    ),
    _periodic(
        5,
        "Paused",
        "5",
        FlowType.EXPENSE,
        FlowFrequency.WEEKLY,
        date(2026, 1, 1),
        enabled=False,
    ),
]


def _pending(number, name, amount, flow_type, on, **fields):
    return PendingFlow(
        id=_id("f7000000", number),
        name=name,
        amount=d(amount),
        currency="EUR",
        flow_type=flow_type,
        category=None,
        status=fields.pop("status", FlowStatus.ACTIVE),
        date=on,
        icon=fields.pop("icon", None),
        **fields,
    )


PENDING_FLOWS = [
    _pending(1, "Gehalt", "300", FlowType.EARNING, date(2026, 12, 15), icon="bonus"),
    _pending(2, "Reparatur", "480.5", FlowType.EXPENSE, date(2027, 1, 15)),
    _pending(
        3,
        "Erledigt",
        "1",
        FlowType.EXPENSE,
        date(2026, 12, 1),
        status=FlowStatus.COMPLETED,
    ),
    _pending(4, "Ohne Datum", "2", FlowType.EARNING, None),
    _pending(5, "Vergangen", "3", FlowType.EARNING, date(2026, 1, 1)),
]

# Labels of transactions: (transaction, label, origin, rule, provider, confidence,
# created at).
TX_LABELS = [
    (1, LABEL_SALARY, "RULE", RULE, None, None, CREATED),
    (1, LABEL_FOOD, "MANUAL", None, None, None, "2026-03-10T09:00:00+01:00"),
    (2, LABEL_SALARY, "EXTERNAL", None, "openai", "0.87", CREATED),
    (2, LABEL_FOOD, "MANUAL", None, "", "", CREATED),
    (5, LABEL_FOOD, "EXTERNAL", None, "local", "0.5000", CREATED),
    (9, LABEL_SALARY, "MANUAL", None, None, None, CREATED),
]
# Transfer pairs: (transaction, its pair, rule).
TRANSFER_PAIRS = [(7, 6, RULE), (6, 7, None)]


async def fill(client):
    await TransactionSQLRepository(client).save(
        Transactions(investment=INVESTMENT_TXS, account=ACCOUNT_TXS)
    )
    await HistoricSQLRepository(client).save(HISTORIC)
    async with client.tx() as cursor:
        for label_id, name in LABELS:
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
                    "EXPENSE",
                    "NEED",
                    CREATED,
                ),
            )
        await cursor.execute(
            "INSERT INTO labeling_rules (id, name, enabled, kind, conditions, "
            "created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
            (str(RULE), "Salary rule", True, "MATCH", "{}", CREATED, CREATED),
        )
        for number, label_id, origin, rule, provider, confidence, when in TX_LABELS:
            await cursor.execute(
                "INSERT INTO account_transaction_labels (tx_id, label_id, origin, "
                "rule_id, provider, confidence, created_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
                (
                    str(tx_id(number)),
                    str(label_id),
                    origin,
                    str(rule) if rule else None,
                    provider,
                    confidence,
                    when,
                ),
            )
        for number, paired, rule in TRANSFER_PAIRS:
            await cursor.execute(
                "INSERT INTO account_transfer_pairs (tx_id, paired_tx_id, rule_id, "
                "created_at) VALUES (?, ?, ?, ?)",
                (
                    str(tx_id(number)),
                    str(tx_id(paired)),
                    str(rule) if rule else None,
                    CREATED,
                ),
            )
    contributions = AutoContributionsSQLRepository(client)
    for entity_id, source, periodic in CONTRIBUTIONS:
        await contributions.save(
            entity_id, AutoContributions(periodic=periodic), source
        )
    periodic_flows = PeriodicFlowRepository(client)
    for flow in PERIODIC_FLOWS:
        await periodic_flows.save(flow)
    pending_flows = PendingFlowRepository(client)
    for flow in PENDING_FLOWS:
        await pending_flows.save(flow)


# The labels the scenario adds; the migrations seed others with new ids.
OWN_LABELS = {str(label_id) for label_id, _ in LABELS}


# --- The invalid database ---------------------------------------------------


def invalid_tx_entity(number: int) -> UUID:
    return _id("f3000000", number)


def invalid_historic_entity(number: int) -> UUID:
    return _id("f5000000", number)


# One entity per transaction with one value Python reads differently or fails
# on: (number, description, kind, SQL changing the row, whether Rust answers).
# The kind names the transaction the entity holds before the change: an account
# transaction, a stock, a fund portfolio or a factoring transaction. Each SQL
# statement takes the transaction's id.
INVALID_TXS = [
    (0, "nothing unusual", "account", None, True),
    (
        1,
        "an amount that is not a number",
        "account",
        "UPDATE account_transactions SET amount = 'NaN' WHERE id = ?",
        False,
    ),
    (
        2,
        "an amount beyond the range of a float",
        "account",
        "UPDATE account_transactions SET amount = '1E+400' WHERE id = ?",
        False,
    ),
    (
        3,
        "an amount with surrounding whitespace and underscores",
        "account",
        "UPDATE account_transactions SET amount = ' 1_000.5 ' WHERE id = ?",
        True,
    ),
    (
        4,
        "an unknown transaction type",
        "account",
        "UPDATE account_transactions SET type = 'TELEPORT' WHERE id = ?",
        False,
    ),
    (
        5,
        "a date that is not ISO 8601",
        "account",
        "UPDATE account_transactions SET date = 'yesterday' WHERE id = ?",
        False,
    ),
    (
        6,
        "a date stored as a number",
        "account",
        "UPDATE account_transactions SET date = '20260101' WHERE id = ?",
        False,
    ),
    (
        7,
        "an id in upper case",
        "account",
        "UPDATE account_transactions SET id = upper(id) WHERE id = ?",
        True,
    ),
    (
        8,
        "missing fees",
        "account",
        "UPDATE account_transactions SET fees = NULL WHERE id = ?",
        False,
    ),
    (
        9,
        "a lock flag in words",
        "account",
        "UPDATE account_transactions SET labels_locked = 'no' WHERE id = ?",
        True,
    ),
    (
        10,
        "a missing source",
        "account",
        "UPDATE account_transactions SET source = NULL WHERE id = ?",
        False,
    ),
    (
        11,
        "a label of an unknown origin",
        "account",
        "INSERT INTO account_transaction_labels (tx_id, label_id, origin, rule_id, "
        "provider, confidence, created_at) VALUES (?, '"
        + str(LABEL_FOOD)
        + "', 'GUESS', NULL, NULL, NULL, '2026-01-01T00:00:00')",
        False,
    ),
    (
        12,
        "a label confidence that is not a number",
        "account",
        "INSERT INTO account_transaction_labels (tx_id, label_id, origin, rule_id, "
        "provider, confidence, created_at) VALUES (?, '"
        + str(LABEL_FOOD)
        + "', 'EXTERNAL', NULL, 'x', 'high', '2026-01-01T00:00:00')",
        False,
    ),
    (
        13,
        "an unknown product type",
        "stock",
        "UPDATE investment_transactions SET product_type = 'LOAN' WHERE id = ?",
        False,
    ),
    (
        14,
        "no product type",
        "stock",
        "UPDATE investment_transactions SET product_type = NULL WHERE id = ?",
        False,
    ),
    (
        15,
        "an unknown equity type",
        "stock",
        "UPDATE investment_transactions SET product_subtype = 'BOND' WHERE id = ?",
        False,
    ),
    (
        16,
        "an empty order date and market",
        "stock",
        "UPDATE investment_transactions SET order_date = '', market = '' WHERE id = ?",
        True,
    ),
    (
        17,
        "an empty portfolio name",
        "fund_portfolio",
        "UPDATE investment_transactions SET portfolio_name = '' WHERE id = ?",
        False,
    ),
    (
        18,
        "a factoring transaction without a net amount",
        "factoring",
        "UPDATE investment_transactions SET net_amount = NULL WHERE id = ?",
        False,
    ),
    (
        19,
        "an account transaction stored as an investment, without its retentions",
        "stock",
        "UPDATE investment_transactions SET product_type = 'ACCOUNT' WHERE id = ?",
        False,
    ),
    (
        20,
        "a date with a space and Z",
        "account",
        "UPDATE account_transactions SET date = '2026-01-01 10:00:00Z' WHERE id = ?",
        True,
    ),
]

# One entity per history entry: (number, description, SQL changing the entry,
# whether Rust answers). Each SQL statement takes the entry's id.
INVALID_HISTORIC = [
    (0, "nothing unusual", None, True),
    (
        1,
        "an invested amount that is not a number",
        "UPDATE investment_historic SET invested = 'NaN' WHERE id = ?",
        False,
    ),
    (
        2,
        "a product type the history does not hold",
        "UPDATE investment_historic SET product_type = 'STOCK_ETF' WHERE id = ?",
        False,
    ),
    (
        3,
        "an extended maturity as an ISO week",
        "UPDATE investment_historic SET extended_maturity = '2027-W01-1' WHERE id = ?",
        False,
    ),
    (
        4,
        "a maturity with a time",
        "UPDATE investment_historic SET maturity = '2026-01-01T10:00:00' WHERE id = ?",
        True,
    ),
    (
        5,
        "an empty effective maturity and source",
        "UPDATE investment_historic SET effective_maturity = '', source = '' "
        "WHERE id = ?",
        True,
    ),
    (
        6,
        "no type",
        "UPDATE investment_historic SET type = NULL WHERE id = ?",
        False,
    ),
    (
        7,
        "a related transaction of an unknown type",
        "UPDATE investment_transactions SET type = 'TELEPORT' WHERE id = "
        "(SELECT tx_id FROM investment_historic_txs WHERE historic_entry_id = ?)",
        False,
    ),
    (
        8,
        "an id in upper case",
        "UPDATE investment_historic SET id = upper(id) WHERE id = ?",
        True,
    ),
]


def _invalid_entities():
    entities = [
        (invalid_tx_entity(number), f"Invalid tx {number}")
        for number, *_ in INVALID_TXS
    ] + [
        (invalid_historic_entity(number), f"Invalid entry {number}")
        for number, *_ in INVALID_HISTORIC
    ]
    # Manual wallets are never disabled; a manual bank would be without an import,
    # and the history leaves out every entry of a disabled entity.
    return [
        Entity(
            id=entity_id,
            name=name,
            natural_id=None,
            type=EntityType.CRYPTO_WALLET,
            origin=EntityOrigin.MANUAL,
            icon_url=None,
        )
        for entity_id, name in entities
    ]


def _invalid_tx(number, kind, entity):
    common = dict(
        id=_id("7b000000", number),
        ref=f"invalid-{number}",
        name=f"Invalid {number}",
        amount=d("10"),
        currency="EUR",
        date=datetime.fromisoformat("2026-01-01T00:00:00+01:00"),
        entity=entity,
        source=DataSource.MANUAL,
    )
    if kind == "account":
        return AccountTx(
            **common,
            type=TxType.OUTFLOW,
            product_type=ProductType.ACCOUNT,
            fees=d("0"),
            retentions=d("0"),
        )
    if kind == "stock":
        return StockTx(
            **common,
            type=TxType.BUY,
            product_type=ProductType.STOCK_ETF,
            isin="DE0007164600",
            market="XETRA",
            price=d("1"),
            fees=d("0"),
            order_date=datetime.fromisoformat("2026-01-01T00:00:00"),
            equity_type=EquityType.STOCK,
        )
    if kind == "fund_portfolio":
        return FundPortfolioTx(
            **common,
            type=TxType.INVESTMENT,
            product_type=ProductType.FUND_PORTFOLIO,
            portfolio_name="Growth",
        )
    if kind == "factoring":
        return FactoringTx(
            **common,
            type=TxType.INVESTMENT,
            product_type=ProductType.FACTORING,
            net_amount=d("10"),
            fees=d("0"),
            retentions=d("0"),
        )
    raise ValueError(kind)


async def fill_invalid(client):
    entities = {entity.id: entity for entity in _invalid_entities()}
    await portfolio._insert_entities(client, list(entities.values()))
    account, investment = [], []
    for number, _, kind, _, _ in INVALID_TXS:
        tx = _invalid_tx(number, kind, entities[invalid_tx_entity(number)])
        (account if kind == "account" else investment).append(tx)
    transactions = TransactionSQLRepository(client)
    await transactions.save(Transactions(investment=investment, account=account))
    entries = []
    for number, *_ in INVALID_HISTORIC:
        related = FactoringTx(
            id=_id("7c000000", number),
            ref=f"invalid-entry-{number}",
            name=f"Invalid entry {number}",
            amount=d("10"),
            currency="EUR",
            type=TxType.INVESTMENT,
            date=datetime.fromisoformat("2026-01-01T00:00:00+01:00"),
            entity=entities[invalid_historic_entity(number)],
            source=DataSource.REAL,
            product_type=ProductType.FACTORING,
            net_amount=d("10"),
            fees=d("0"),
            retentions=d("0"),
        )
        await transactions.save(Transactions(investment=[related]))
        entries.append(
            RealEstateCFEntry(
                id=_id("4f000000", number),
                name=f"Invalid entry {number}",
                invested=d("10"),
                repaid=None,
                returned=None,
                currency="EUR",
                last_invest_date=datetime.fromisoformat("2026-01-01T00:00:00+01:00"),
                last_tx_date=datetime.fromisoformat("2026-01-01T00:00:00+01:00"),
                effective_maturity=datetime.fromisoformat("2026-06-01T00:00:00"),
                net_return=None,
                fees=None,
                retentions=None,
                interests=None,
                state=None,
                entity=entities[invalid_historic_entity(number)],
                product_type=ProductType.REAL_ESTATE_CF,
                related_txs=[related],
                interest_rate=d("0.1"),
                maturity=date(2026, 6, 1),
                extended_maturity=date(2026, 12, 1),
                type="LENDING",
                business_type="RESIDENTIAL",
            )
        )
    await HistoricSQLRepository(client).save(entries)
    async with client.tx() as cursor:
        await cursor.execute(
            "INSERT INTO labels (id, key, name, description, color, icon, "
            "category, subcategory, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            (
                str(LABEL_FOOD),
                None,
                "Food",
                None,
                None,
                None,
                "EXPENSE",
                "NEED",
                CREATED,
            ),
        )
        for number, _, _, sql, _ in INVALID_TXS:
            if sql is not None:
                await cursor.execute(sql, (str(_id("7b000000", number)),))
        for number, _, sql, _ in INVALID_HISTORIC:
            if sql is not None:
                await cursor.execute(sql, (str(_id("4f000000", number)),))
