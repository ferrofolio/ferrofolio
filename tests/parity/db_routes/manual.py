# SPDX-License-Identifier: AGPL-3.0-only
"""The manual database: manual data whose writes slice P6 ports.

It holds two manual entities with manual account and lending transactions, a
manual crowdfunding entry of the history with its related transactions (one tagged
as created by a settlement, one on its day of maturity, one before), a manual
factoring entry without related transactions, a crypto wallet no position names,
and the records of a manual import made on TODAY, the day the clock of the slices
that read it answers, so that a change on that day replaces the records of the
import instead of starting a new one.
"""

from datetime import date, datetime
from uuid import UUID

from domain.crypto import AddressSource, CryptoWallet
from domain.dezimal import Dezimal
from domain.entity import Entity, EntityOrigin, EntityType, Feature
from domain.fetch_record import DataSource
from domain.global_position import ProductType
from domain.historic import FactoringEntry, RealEstateCFEntry
from domain.transactions import (
    AccountTx,
    FactoringTx,
    RealEstateCFTx,
    Transactions,
    TxType,
)
from domain.virtual_data import VirtualDataImport, VirtualDataSource
from infrastructure.repository.crypto.crypto_wallet_repository import (
    CryptoWalletRepository,
)
from infrastructure.repository.entity.entity_repository import EntitySQLRepository
from infrastructure.repository.historic.historic_repository import (
    HistoricSQLRepository,
)
from infrastructure.repository.transaction.transaction_repository import (
    TransactionSQLRepository,
)
from infrastructure.repository.virtual.virtual_import_repository import (
    VirtualImportRepository,
)

from db_routes.harness import Scenario

TODAY = date(2026, 11, 18)


def _id(prefix: str, number: int) -> str:
    return str(UUID(f"{prefix}-0000-4000-8000-{number:012d}"))


def entity(number: int) -> str:
    return _id("e7000000", number)


def tx(number: int) -> str:
    return _id("7e000000", number)


def entry(number: int) -> str:
    return _id("4d000000", number)


WALLET = _id("cd000000", 1)
IMPORT_TODAY = _id("1e000000", 1)
IMPORT_EARLIER = _id("1e000000", 2)

BANK, LENDER = entity(1), entity(2)
ENTITIES = [
    Entity(
        id=UUID(BANK),
        name="Sparkasse",
        natural_id=None,
        type=EntityType.FINANCIAL_INSTITUTION,
        origin=EntityOrigin.MANUAL,
        icon_url=None,
    ),
    Entity(
        id=UUID(LENDER),
        name="Crowd lender",
        natural_id=None,
        type=EntityType.FINANCIAL_INSTITUTION,
        origin=EntityOrigin.MANUAL,
        icon_url=None,
    ),
]


def _entity(entity_id: str) -> Entity:
    return next(item for item in ENTITIES if str(item.id) == entity_id)


def d(text: str) -> Dezimal:
    return Dezimal(text)


def _account(number, entity_id, tx_type, amount, when, source=DataSource.MANUAL):
    return AccountTx(
        id=UUID(tx(number)),
        ref=f"m{number}",
        name=f"Manual {number}",
        amount=d(amount),
        currency="EUR",
        type=tx_type,
        date=datetime.fromisoformat(when),
        entity=_entity(entity_id),
        source=source,
        product_type=ProductType.ACCOUNT,
        fees=d("0"),
        retentions=d("0"),
    )


def _lending(cls, product, number, tx_type, amount, when, ref=None):
    return cls(
        id=UUID(tx(number)),
        ref=ref or f"l{number}",
        name=f"Lending {number}",
        amount=d(amount),
        currency="EUR",
        type=tx_type,
        date=datetime.fromisoformat(when),
        entity=_entity(LENDER),
        source=DataSource.MANUAL,
        product_type=product,
        fees=d("0"),
        retentions=d("0"),
        net_amount=d(amount),
    )


ACCOUNT_TXS = [
    _account(1, BANK, TxType.OUTFLOW, "-20", "2026-11-02T10:00:00+01:00"),
    _account(2, BANK, TxType.INFLOW, "35.5", "2026-11-03T10:00:00+01:00"),
    _account(3, LENDER, TxType.INFLOW, "10", "2026-10-03T10:00:00+02:00"),
]

CF = ProductType.REAL_ESTATE_CF
INVESTMENT_TXS = [
    _lending(
        RealEstateCFTx, CF, 10, TxType.INVESTMENT, "1000", "2025-01-10T00:00:00+01:00"
    ),
    _lending(
        RealEstateCFTx, CF, 11, TxType.REPAYMENT, "200", "2026-06-30T09:00:00+02:00"
    ),
    _lending(
        RealEstateCFTx,
        CF,
        12,
        TxType.INTEREST,
        "80",
        "2026-11-01T00:00:00+01:00",
        ref="manual-settlement-0123456789abcdef",
    ),
    _lending(
        RealEstateCFTx, CF, 13, TxType.REPAYMENT, "800", "2026-11-01T12:00:00+01:00"
    ),
    # A lending transaction of no history entry.
    _lending(
        FactoringTx,
        ProductType.FACTORING,
        14,
        TxType.INVESTMENT,
        "300",
        "2026-09-01T00:00:00+02:00",
    ),
]


def _related(*numbers):
    return [item for item in INVESTMENT_TXS if str(item.id) in {tx(n) for n in numbers}]


HISTORIC = [
    RealEstateCFEntry(
        id=UUID(entry(1)),
        name="Flats",
        invested=d("1000"),
        repaid=d("1000"),
        returned=d("1080"),
        currency="EUR",
        last_invest_date=datetime.fromisoformat("2025-01-10T00:00:00+01:00"),
        last_tx_date=datetime.fromisoformat("2026-11-01T12:00:00+01:00"),
        effective_maturity=datetime.fromisoformat("2026-11-01T00:00:00+01:00"),
        net_return=d("80"),
        fees=None,
        retentions=None,
        interests=d("80"),
        state="COMPLETED",
        entity=_entity(LENDER),
        product_type=CF,
        related_txs=_related(10, 11, 12, 13),
        source=DataSource.MANUAL,
        manual_key="manual-flats",
        interest_rate=d("0.08"),
        maturity=date(2026, 10, 31),
        extended_maturity=None,
        type="LENDING",
        business_type="RESIDENTIAL",
    ),
    FactoringEntry(
        id=UUID(entry(2)),
        name="Invoice",
        invested=d("300"),
        repaid=None,
        returned=None,
        currency="EUR",
        last_invest_date=datetime.fromisoformat("2026-09-01T00:00:00+02:00"),
        last_tx_date=datetime.fromisoformat("2026-09-01T00:00:00+02:00"),
        effective_maturity=None,
        net_return=None,
        fees=None,
        retentions=None,
        interests=None,
        state="DEFAULTED",
        entity=_entity(LENDER),
        product_type=ProductType.FACTORING,
        related_txs=[],
        source=DataSource.MANUAL,
        manual_key="manual-invoice",
        interest_rate=d("0.1"),
        gross_interest_rate=d("0.12"),
        maturity=date(2026, 12, 1),
        type="INVOICE",
    ),
]

TODAY_NOON = "2026-11-18T09:00:00+01:00"
EARLIER = "2026-10-01T09:00:00+02:00"
IMPORTS = [
    (IMPORT_EARLIER, EARLIER, Feature.TRANSACTIONS, LENDER),
    (IMPORT_TODAY, TODAY_NOON, Feature.TRANSACTIONS, BANK),
    (IMPORT_TODAY, TODAY_NOON, Feature.TRANSACTIONS, LENDER),
    (IMPORT_TODAY, TODAY_NOON, Feature.AUTO_CONTRIBUTIONS, BANK),
]


async def fill(client):
    entities = EntitySQLRepository(client)
    for item in ENTITIES:
        await entities.insert(item)
    await TransactionSQLRepository(client).save(
        Transactions(investment=INVESTMENT_TXS, account=ACCOUNT_TXS)
    )
    await HistoricSQLRepository(client).save(HISTORIC)
    await VirtualImportRepository(client).insert(
        [
            VirtualDataImport(
                import_id=UUID(import_id),
                global_position_id=None,
                source=VirtualDataSource.MANUAL,
                date=datetime.fromisoformat(when),
                feature=feature,
                entity_id=UUID(entity_id),
            )
            for import_id, when, feature, entity_id in IMPORTS
        ]
    )
    await CryptoWalletRepository(client).insert(
        CryptoWallet(
            id=UUID(WALLET),
            entity_id=UUID(BANK),
            addresses=["manual-fixture-address"],
            name="Unused",
            address_source=AddressSource.MANUAL,
            hd_wallet=None,
        )
    )


# Every table the scenario writes, with the columns the writer takes from the
# clock or generates at random.
TABLES = {
    "entities": (),
    "account_transactions": ("created_at",),
    "investment_transactions": ("created_at",),
    "investment_historic": ("created_at",),
    "investment_historic_txs": (),
    "virtual_data_imports": ("id",),
    "crypto_wallets": ("created_at",),
    "crypto_wallet_addresses": (),
}

MANUAL = Scenario("manual", fill, TABLES)
