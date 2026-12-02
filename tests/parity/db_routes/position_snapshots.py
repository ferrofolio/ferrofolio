# SPDX-License-Identifier: AGPL-3.0-only
"""The positions database: manual snapshots whose writes slice P8c ports.

It holds three manual entities in one manual import made the day before TODAY,
so that a write on TODAY starts a new import that carries the others forward:

- a bank with an account, a credit card linked to it, a tracked fixed-rate
  mortgage and an ETF that tracks its quote by ISIN;
- a crowdfunding platform with a running real estate crowdfunding investment and
  a running factoring invoice, each with its manual row of the history and the
  investment transaction, and a settled crowdfunding investment of the history
  whose repayment and interest a settlement created;
- a cold storage holding bitcoin outside a wallet, registered as a crypto asset;

the commodities' real position (gold, valued the day before), and a pending
earning in euros and a pending expense in dollars. `THROTTLED` holds the runs of
the tracked updates two hours before noon of TODAY.
"""

from datetime import date, datetime, timedelta, timezone
from uuid import UUID

from application.use_cases.manual_historic_common import ManualHistoricWriter
from domain.commodity import CommodityType, WeightUnit
from domain.crypto import CryptoAsset, CryptoCurrencyType
from domain.dezimal import Dezimal
from domain.earnings_expenses import FlowStatus, FlowType, PendingFlow
from domain.entity import Entity, EntityOrigin, EntityType, Feature
from domain.fetch_record import DataSource
from domain.global_position import (
    Account,
    Accounts,
    AccountType,
    Card,
    Cards,
    CardType,
    Commodities,
    Commodity,
    CryptoCurrencies,
    CryptoCurrencyPosition,
    CryptoCurrencyWallet,
    EquityType,
    FactoringDetail,
    FactoringInvestments,
    GlobalPosition,
    InstallmentFrequency,
    InterestType,
    Loan,
    Loans,
    LoanType,
    ManualEntryData,
    ManualPositionData,
    ProductType,
    RealEstateCFDetail,
    RealEstateCFInvestments,
    StockDetail,
    StockInvestments,
)
from domain.historic import FactoringEntry, RealEstateCFEntry
from domain.native_entities import COMMODITIES
from domain.transactions import FactoringTx, RealEstateCFTx, Transactions, TxType
from domain.virtual_data import VirtualDataImport, VirtualDataSource
from infrastructure.repository.crypto.crypto_asset_repository import (
    CryptoAssetRegistryRepository,
)
from infrastructure.repository.earnings_expenses.pending_flow_repository import (
    PendingFlowRepository,
)
from infrastructure.repository.entity.entity_repository import EntitySQLRepository
from infrastructure.repository.historic.historic_repository import (
    HistoricSQLRepository,
)
from infrastructure.repository.position.manual_position_data_repository import (
    ManualPositionDataSQLRepository,
)
from infrastructure.repository.position.position_repository import (
    PositionSQLRepository,
)
from infrastructure.repository.transaction.transaction_repository import (
    TransactionSQLRepository,
)
from infrastructure.repository.virtual.virtual_import_repository import (
    VirtualImportRepository,
)

from db_routes.harness import Scenario
from db_routes.manual import TODAY

CET = timezone(timedelta(hours=1))
YESTERDAY = datetime(TODAY.year, TODAY.month, TODAY.day - 1, 12, tzinfo=CET)


def _id(prefix: str, number: int) -> str:
    return str(UUID(f"{prefix}-0000-4000-8000-{number:012d}"))


def ent(number: int) -> str:
    return _id("e8000000", number)


def pos(number: int) -> str:
    return _id("9a000000", number)


def item(number: int) -> str:
    return _id("1e000000", number)


def hist(number: int) -> str:
    return _id("4b000000", number)


def flow(number: int) -> str:
    return _id("f8000000", number)


BANK, CROWD, COINS = ent(1), ent(2), ent(3)
ACCOUNT, CARD, LOAN, ETF = item(1), item(2), item(3), item(4)
REAL_ESTATE, INVOICE, BITCOIN = item(5), item(6), item(7)
ASSET = item(8)
ONGOING_RE, ONGOING_INVOICE, SETTLED = hist(1), hist(2), hist(3)
EARNING, EXPENSE = flow(1), flow(2)
IMPORT = _id("1a000000", 1)


def d(text: str) -> Dezimal:
    return Dezimal(text)


def _entity(entity_id: str, name: str) -> Entity:
    return Entity(
        id=UUID(entity_id),
        name=name,
        natural_id=None,
        type=EntityType.FINANCIAL_INSTITUTION,
        origin=EntityOrigin.MANUAL,
        icon_url=None,
    )


ENTITIES = [
    _entity(BANK, "Manual Bank"),
    _entity(CROWD, "Crowd Platform"),
    _entity(COINS, "Cold Storage"),
]


def _real_estate():
    return RealEstateCFDetail(
        id=UUID(REAL_ESTATE),
        name="Flat Madrid",
        amount=d("2000"),
        pending_amount=d("2000"),
        currency="EUR",
        interest_rate=d("0.080000"),
        start=datetime(2026, 1, 10, tzinfo=CET),
        maturity=date(2027, 1, 10),
        type="LOAN",
        state="FUNDED",
        business_type="RESIDENTIAL",
        source=DataSource.MANUAL,
    )


def _invoice():
    return FactoringDetail(
        id=UUID(INVOICE),
        name="Invoice 42",
        amount=d("1500"),
        currency="EUR",
        interest_rate=d("0.070000"),
        start=datetime(2026, 3, 1, tzinfo=CET),
        maturity=date(2026, 12, 1),
        type="INVOICE",
        state="ACTIVE",
        source=DataSource.MANUAL,
    )


def _positions():
    bank = GlobalPosition(
        id=UUID(pos(1)),
        entity=ENTITIES[0],
        date=YESTERDAY,
        source=DataSource.MANUAL,
        products={
            ProductType.ACCOUNT: Accounts(
                [
                    Account(
                        id=UUID(ACCOUNT),
                        total=d("1000.50"),
                        currency="EUR",
                        type=AccountType.CHECKING,
                        name="Main",
                        source=DataSource.MANUAL,
                    )
                ]
            ),
            ProductType.CARD: Cards(
                [
                    Card(
                        id=UUID(CARD),
                        currency="EUR",
                        type=CardType.CREDIT,
                        used=d("120.00"),
                        name="Visa",
                        related_account=UUID(ACCOUNT),
                        source=DataSource.MANUAL,
                    )
                ]
            ),
            ProductType.LOAN: Loans(
                [
                    Loan(
                        id=UUID(LOAN),
                        type=LoanType.MORTGAGE,
                        currency="EUR",
                        current_installment=d("450.12"),
                        interest_rate=d("0.035000"),
                        loan_amount=d("100000"),
                        creation=date(2024, 1, 15),
                        maturity=date(2044, 1, 15),
                        principal_outstanding=d("95000.00"),
                        interest_type=InterestType.FIXED,
                        installment_frequency=InstallmentFrequency.MONTHLY,
                        name="Home",
                        source=DataSource.MANUAL,
                    )
                ]
            ),
            ProductType.STOCK_ETF: StockInvestments(
                [
                    StockDetail(
                        id=UUID(ETF),
                        name="iShares Core MSCI World",
                        ticker="EUNL",
                        isin="IE00B4L5Y983",
                        market="XETRA",
                        shares=d("10"),
                        initial_investment=d("1000"),
                        average_buy_price=d("100"),
                        market_value=d("1200"),
                        currency="EUR",
                        type=EquityType.ETF,
                        source=DataSource.MANUAL,
                    )
                ]
            ),
        },
    )
    crowd = GlobalPosition(
        id=UUID(pos(2)),
        entity=ENTITIES[1],
        date=YESTERDAY,
        source=DataSource.MANUAL,
        products={
            ProductType.REAL_ESTATE_CF: RealEstateCFInvestments([_real_estate()]),
            ProductType.FACTORING: FactoringInvestments([_invoice()]),
        },
    )
    coins = GlobalPosition(
        id=UUID(pos(3)),
        entity=ENTITIES[2],
        date=YESTERDAY,
        source=DataSource.MANUAL,
        products={
            ProductType.CRYPTO: CryptoCurrencies(
                [
                    CryptoCurrencyWallet(
                        assets=[
                            CryptoCurrencyPosition(
                                id=UUID(BITCOIN),
                                symbol="BTC",
                                amount=d("0.5"),
                                type=CryptoCurrencyType.NATIVE,
                                name="Bitcoin",
                                crypto_asset=CryptoAsset(
                                    id=UUID(ASSET),
                                    name="Bitcoin",
                                    symbol="BTC",
                                    icon_urls=["https://img/btc.png"],
                                    external_ids={"COINGECKO": "bitcoin"},
                                ),
                                market_value=d("40000"),
                                currency="EUR",
                                source=DataSource.MANUAL,
                            )
                        ]
                    )
                ]
            )
        },
    )
    metals = GlobalPosition(
        id=UUID(pos(4)),
        entity=COMMODITIES,
        date=YESTERDAY,
        source=DataSource.REAL,
        products={
            ProductType.COMMODITY: Commodities(
                [
                    Commodity(
                        id=UUID(item(9)),
                        name="Gold bar",
                        type=CommodityType.GOLD,
                        amount=d("10"),
                        unit=WeightUnit.GRAM,
                        market_value=d("700"),
                        currency="EUR",
                    )
                ]
            )
        },
    )
    return [bank, crowd, coins, metals]


def _lending(cls, product, number, entity, tx_type, amount, when, ref):
    return cls(
        id=UUID(_id("7f000000", number)),
        ref=ref,
        name="tx",
        amount=d(amount),
        currency="EUR",
        type=tx_type,
        date=when,
        entity=entity,
        source=DataSource.MANUAL,
        product_type=product,
        fees=d("0"),
        retentions=d("0"),
        net_amount=d(amount),
    )


def _history():
    crowd = ENTITIES[1]
    re_tx = _lending(
        RealEstateCFTx,
        ProductType.REAL_ESTATE_CF,
        1,
        crowd,
        TxType.INVESTMENT,
        "2000",
        datetime(2026, 1, 10, tzinfo=CET),
        "manual-" + "a" * 32,
    )
    invoice_tx = _lending(
        FactoringTx,
        ProductType.FACTORING,
        2,
        crowd,
        TxType.INVESTMENT,
        "1500",
        datetime(2026, 3, 1, tzinfo=CET),
        "manual-" + "b" * 32,
    )
    settled_txs = [
        _lending(
            RealEstateCFTx,
            ProductType.REAL_ESTATE_CF,
            3,
            crowd,
            TxType.INVESTMENT,
            "1000",
            datetime(2025, 5, 1, tzinfo=CET),
            "manual-" + "c" * 32,
        ),
        _lending(
            RealEstateCFTx,
            ProductType.REAL_ESTATE_CF,
            4,
            crowd,
            TxType.REPAYMENT,
            "1000",
            datetime(2026, 5, 1, tzinfo=CET),
            "manual-settlement-" + "d" * 32,
        ),
        _lending(
            RealEstateCFTx,
            ProductType.REAL_ESTATE_CF,
            5,
            crowd,
            TxType.INTEREST,
            "80",
            datetime(2026, 5, 1, tzinfo=CET),
            "manual-settlement-" + "e" * 32,
        ),
    ]
    common = dict(
        currency="EUR",
        entity=crowd,
        entity_account_id=None,
        source=DataSource.MANUAL,
        net_return=None,
        fees=None,
        retentions=None,
        interests=None,
        repaid=None,
        returned=None,
        effective_maturity=None,
    )
    entries = [
        RealEstateCFEntry(
            id=UUID(ONGOING_RE),
            name="Flat Madrid",
            invested=d("2000"),
            last_invest_date=datetime(2026, 1, 10, tzinfo=CET),
            last_tx_date=datetime(2026, 1, 10, tzinfo=CET),
            state="FUNDED",
            product_type=ProductType.REAL_ESTATE_CF,
            related_txs=[re_tx],
            manual_key=ManualHistoricWriter.manual_key_for(UUID(CROWD), _real_estate()),
            interest_rate=d("0.080000"),
            maturity=date(2027, 1, 10),
            extended_maturity=None,
            type="LOAN",
            business_type="RESIDENTIAL",
            **common,
        ),
        FactoringEntry(
            id=UUID(ONGOING_INVOICE),
            name="Invoice 42",
            invested=d("1500"),
            last_invest_date=datetime(2026, 3, 1, tzinfo=CET),
            last_tx_date=datetime(2026, 3, 1, tzinfo=CET),
            state="ACTIVE",
            product_type=ProductType.FACTORING,
            related_txs=[invoice_tx],
            manual_key=ManualHistoricWriter.manual_key_for(UUID(CROWD), _invoice()),
            interest_rate=d("0.070000"),
            gross_interest_rate=d("0.070000"),
            maturity=date(2026, 12, 1),
            type="INVOICE",
            **common,
        ),
        RealEstateCFEntry(
            id=UUID(SETTLED),
            name="Flat Sevilla",
            invested=d("1000"),
            last_invest_date=datetime(2025, 5, 1, tzinfo=CET),
            last_tx_date=datetime(2026, 5, 1, tzinfo=CET),
            state="COMPLETED",
            product_type=ProductType.REAL_ESTATE_CF,
            related_txs=settled_txs,
            # The key unsettling computes from the investment it restores.
            manual_key=ManualHistoricWriter.manual_key_for(
                UUID(CROWD),
                RealEstateCFDetail(
                    id=UUID(SETTLED),
                    name="Flat Sevilla",
                    amount=d("1000"),
                    pending_amount=d("0"),
                    currency="EUR",
                    interest_rate=d("0.080000"),
                    start=datetime(2025, 5, 1, tzinfo=CET),
                    maturity=date(2026, 5, 1),
                    type="LOAN",
                    state="COMPLETED",
                ),
            ),
            interest_rate=d("0.080000"),
            maturity=date(2026, 5, 1),
            extended_maturity=None,
            type="LOAN",
            business_type="RESIDENTIAL",
            **{**common, "effective_maturity": datetime(2026, 5, 1, tzinfo=CET)},
        ),
    ]
    return [re_tx, invoice_tx, *settled_txs], entries


async def fill(client):
    entities = EntitySQLRepository(client)
    for entity in ENTITIES:
        await entities.insert(entity)
    await CryptoAssetRegistryRepository(client).save(
        CryptoAsset(
            id=UUID(ASSET),
            name="Bitcoin",
            symbol="BTC",
            icon_urls=["https://img/btc.png"],
            external_ids={"COINGECKO": "bitcoin"},
        )
    )
    positions = PositionSQLRepository(client)
    for position in _positions():
        await positions.save(position)
    await ManualPositionDataSQLRepository(client).save(
        [
            ManualPositionData(
                entry_id=UUID(LOAN),
                global_position_id=UUID(pos(1)),
                product_type=ProductType.LOAN,
                data=ManualEntryData(track=True),
            ),
            ManualPositionData(
                entry_id=UUID(ETF),
                global_position_id=UUID(pos(1)),
                product_type=ProductType.STOCK_ETF,
                data=ManualEntryData(tracker_key="IE00B4L5Y983"),
            ),
        ]
    )
    txs, entries = _history()
    await TransactionSQLRepository(client).save(Transactions(investment=txs))
    await HistoricSQLRepository(client).save(entries)
    await VirtualImportRepository(client).insert(
        [
            VirtualDataImport(
                import_id=UUID(IMPORT),
                global_position_id=UUID(pos(number)),
                source=VirtualDataSource.MANUAL,
                date=YESTERDAY,
                feature=Feature.POSITION,
                entity_id=UUID(entity_id),
            )
            for number, entity_id in ((1, BANK), (2, CROWD), (3, COINS))
        ]
    )
    pending = PendingFlowRepository(client)
    for flow_id, name, amount, currency, flow_type in (
        (EARNING, "Refund", "200", "EUR", FlowType.EARNING),
        (EXPENSE, "Hosting", "50", "USD", FlowType.EXPENSE),
    ):
        await pending.save(
            PendingFlow(
                id=UUID(flow_id),
                name=name,
                amount=d(amount),
                currency=currency,
                flow_type=flow_type,
                category=None,
                status=FlowStatus.ACTIVE,
                date=date(2026, 11, 30),
                icon=None,
            )
        )


TABLES = {
    "entities": (),
    "global_positions": (),
    "account_positions": (),
    "card_positions": (),
    "loan_positions": (),
    "stock_positions": (),
    # The profitability Python's dataclasses take from the clock.
    "real_estate_cf_positions": ("profitability",),
    "factoring_positions": ("profitability",),
    "crypto_currency_positions": (),
    "commodity_positions": (),
    "manual_position_data": (),
    "investment_transactions": ("created_at",),
    "investment_historic": ("created_at",),
    "investment_historic_txs": (),
    "virtual_data_imports": ("id",),
    "pending_flows": (),
}

POSITIONS = Scenario("positions", fill, TABLES)


async def fill_throttled(client):
    when = datetime(TODAY.year, TODAY.month, TODAY.day, 10, tzinfo=CET).isoformat()
    async with client.tx() as cursor:
        for number, name in ((1, "TRACKED_QUOTES"), (2, "TRACKED_LOANS")):
            await cursor.execute(
                "INSERT INTO tracked_updates (id, use_case_name, last_executed_at) "
                "VALUES (?, ?, ?)",
                (_id("7a000000", number), name, when),
            )


THROTTLED = Scenario("throttled", fill_throttled, {"tracked_updates": ()})
