# SPDX-License-Identifier: AGPL-3.0-only
"""The databases of the positions, entities and integrations slices.

The portfolio database holds what a user's data looks like after a while, written
by the Python repositories: the seeded native entities with logins (one current,
one expired, one of a deleted account), entities linked through providers (linked,
unlinked, never linked), entities the user enters (one in the last import, one only
in an older one, a wallet), connected wallets (an HD wallet, wallets of addresses),
integrations switched on, expired and off, last fetches, and positions of every
product type: real ones, older ones that a newer one replaces, one per account of
an entity, ones of a deleted account and of a disabled entity, and manual ones of
the last import of virtual data. Values cover the optional fields set and unset,
amounts in every spelling `str(Dezimal)` writes, naive and aware times, Unicode,
and a chain stored before it was normalized.

The invalid database holds one value per entity that Python reads differently or
fails on, so that a query for one entity finds exactly one of them, plus a login
with a naive expiration (entities) and an integration without a payload schema
(integrations).
"""

import sys
from datetime import date, datetime
from pathlib import Path
from uuid import UUID

# The generator imports the slices before the harness, which sets up the path for
# the backend, so set it up here as well.
sys.path.insert(0, str(Path(__file__).resolve().parents[3] / "ferrofolio"))

from db_routes.harness import Scenario  # noqa: E402
from domain.commodity import CommodityType, WeightUnit  # noqa: E402
from domain.crypto import (  # noqa: E402
    AddressSource,
    CryptoAsset,
    CryptoCurrencyType,
    CryptoPositionType,
    CryptoWallet,
    HDAddress,
    HDWallet,
)
from domain.dezimal import Dezimal  # noqa: E402
from domain.entity import EntityOrigin, EntityType, Feature  # noqa: E402
from domain.entity_account import EntityAccount  # noqa: E402
from domain.external_entity import ExternalEntity, ExternalEntityStatus  # noqa: E402
from domain.external_integration import ExternalIntegrationId  # noqa: E402
from domain.fetch_record import DataSource, FetchRecord  # noqa: E402
from domain.global_position import (  # noqa: E402
    Account,
    Accounts,
    AccountType,
    AssetType,
    Card,
    Cards,
    CardType,
    Commodities,
    Commodity,
    CreditDetail,
    Credits,
    Crowdlending,
    CryptoCurrencies,
    CryptoCurrencyPosition,
    CryptoCurrencyWallet,
    Deposit,
    Deposits,
    DerivativeContractType,
    DerivativeDetail,
    DerivativePositions,
    EquityType,
    FactoringDetail,
    FactoringInvestments,
    FundDetail,
    FundInvestments,
    FundPortfolio,
    FundPortfolios,
    FundType,
    GlobalPosition,
    InstallmentFrequency,
    InterestType,
    Loan,
    Loans,
    LoanType,
    ManualEntryData,
    ManualPositionData,
    MarginType,
    PositionDirection,
    ProductType,
    RealEstateCFDetail,
    RealEstateCFInvestments,
    StockDetail,
    StockInvestments,
)
from domain.native_entities import (  # noqa: E402
    BINANCE,
    BITCOIN,
    COMMODITIES,
    ETHEREUM,
    TRADE_REPUBLIC,
)
from domain.public_key import CoinType, ScriptType  # noqa: E402
from domain.virtual_data import VirtualDataImport, VirtualDataSource  # noqa: E402
from infrastructure.repository.credentials.credentials_repository import (  # noqa: E402
    CredentialsRepository,
)
from infrastructure.repository.crypto.crypto_asset_repository import (  # noqa: E402
    CryptoAssetRegistryRepository,
)
from infrastructure.repository.crypto.crypto_wallet_repository import (  # noqa: E402
    CryptoWalletRepository,
)
from infrastructure.repository.entity.entity_repository import (  # noqa: E402
    EntitySQLRepository,
)
from infrastructure.repository.entity.external_entity_repository import (  # noqa: E402
    ExternalEntityRepository,
)
from infrastructure.repository.entity_account.entity_account_repository import (  # noqa: E402
    EntityAccountRepository,
)
from infrastructure.repository.external_integration.external_integration_repository import (  # noqa: E402
    ExternalIntegrationRepository,
)
from infrastructure.repository.fetch.last_fetches_repository import (  # noqa: E402
    LastFetchesRepository,
)
from infrastructure.repository.position.manual_position_data_repository import (  # noqa: E402
    ManualPositionDataSQLRepository,
)
from infrastructure.repository.position.position_repository import (  # noqa: E402
    PositionSQLRepository,
)
from infrastructure.repository.virtual.virtual_import_repository import (  # noqa: E402
    VirtualImportRepository,
)
from domain.entity import Entity  # noqa: E402

TODAY = date(2026, 11, 18)

TR = TRADE_REPUBLIC.id
BIN = BINANCE.id
BTC = BITCOIN.id
ETH = ETHEREUM.id
COMMODITY = COMMODITIES.id


def _id(prefix: str, number: int) -> UUID:
    return UUID(f"{prefix}-0000-4000-8000-{number:012d}")


def _entity_id(number: int) -> UUID:
    return _id("f1000000", number)


EXT_LINKED = _entity_id(1)
EXT_UNLINKED = _entity_id(2)
EXT_NEVER = _entity_id(3)
MANUAL_BANK = _entity_id(4)
MANUAL_OLD = _entity_id(5)
MANUAL_WALLET = _entity_id(6)

OWN_ENTITIES = [
    Entity(
        id=EXT_LINKED,
        name="Ext Bank",
        natural_id="EXTBANK1",
        type=EntityType.FINANCIAL_INSTITUTION,
        origin=EntityOrigin.EXTERNALLY_PROVIDED,
        icon_url="https://example.invalid/ext.png",
    ),
    Entity(
        id=EXT_UNLINKED,
        name="Ext Two",
        natural_id=None,
        type=EntityType.FINANCIAL_INSTITUTION,
        origin=EntityOrigin.EXTERNALLY_PROVIDED,
        icon_url=None,
    ),
    Entity(
        id=EXT_NEVER,
        name="Ext Never",
        natural_id=None,
        type=EntityType.FINANCIAL_INSTITUTION,
        origin=EntityOrigin.EXTERNALLY_PROVIDED,
        icon_url=None,
    ),
    Entity(
        id=MANUAL_BANK,
        name="Bänk Ü €",
        natural_id=None,
        type=EntityType.FINANCIAL_INSTITUTION,
        origin=EntityOrigin.MANUAL,
        icon_url="tag",
    ),
    Entity(
        id=MANUAL_OLD,
        name="Manual Old",
        natural_id=None,
        type=EntityType.FINANCIAL_INSTITUTION,
        origin=EntityOrigin.MANUAL,
        icon_url=None,
    ),
    Entity(
        id=MANUAL_WALLET,
        name="Cold Wallet",
        natural_id=None,
        type=EntityType.CRYPTO_WALLET,
        origin=EntityOrigin.MANUAL,
        icon_url=None,
    ),
]

EA_TR_MAIN = _id("ea000000", 1)
EA_TR_SECOND = _id("ea000000", 2)
EA_TR_DELETED = _id("ea000000", 3)
EA_BINANCE = _id("ea000000", 4)

W_BTC_HD = _id("cb000000", 1)
W_BTC_PAPER = _id("cb000000", 2)
W_ETH = _id("cb000000", 3)
W_COLD = _id("cb000000", 4)

ASSET_FIXTURE = _id("ad000000", 1)
ASSET_BARE = _id("ad000000", 2)
ASSET_FALSY = _id("ad000000", 3)
# Seeded by the genesis migration with a fixed id.
ASSET_BNFCR = UUID("bfc00000-0000-0000-0000-000000000001")
INVALID_ASSET = _id("ad000000", 9)
FIXED_ASSETS = {
    str(asset)
    for asset in (ASSET_FIXTURE, ASSET_BARE, ASSET_FALSY, ASSET_BNFCR, INVALID_ASSET)
}

IMPORT_OLD = _id("1d000000", 1)
IMPORT_LAST = _id("1d000000", 2)


def _gp(number: int) -> UUID:
    return _id("90000000", number)


def _entry(number: int) -> UUID:
    return _id("e1000000", number)


def d(value: str) -> Dezimal:
    return Dezimal(value)


def _entity(entity_id: UUID) -> Entity:
    for entity in OWN_ENTITIES:
        if entity.id == entity_id:
            return entity
    for native in (TRADE_REPUBLIC, BINANCE, BITCOIN, ETHEREUM, COMMODITIES):
        if native.id == entity_id:
            return Entity(
                id=native.id,
                name=native.name,
                natural_id=native.natural_id,
                type=native.type,
                origin=native.origin,
                icon_url=native.icon_url,
            )
    raise KeyError(entity_id)


def _position(
    number, entity_id, when, products, *, source=DataSource.REAL, account=None
):
    return GlobalPosition(
        id=_gp(number),
        entity=_entity(entity_id),
        date=datetime.fromisoformat(when),
        products=products,
        source=source,
        entity_account_id=account,
    )


def _account(number, total, account_type=AccountType.CHECKING, **fields):
    return Account(
        id=_entry(number),
        total=d(total),
        currency=fields.pop("currency", "EUR"),
        type=account_type,
        **fields,
    )


def _loan(number, creation, maturity, **fields):
    defaults = dict(
        type=LoanType.STANDARD,
        currency="EUR",
        current_installment=d("450.10"),
        interest_rate=d("0.0325"),
        loan_amount=d("100000"),
        principal_outstanding=d("80000.50"),
    )
    defaults.update(fields)
    return Loan(
        id=_entry(number),
        creation=date.fromisoformat(creation),
        maturity=date.fromisoformat(maturity),
        **defaults,
    )


def _crypto(number, symbol, amount, **fields):
    # The table requires a name.
    fields.setdefault("name", symbol)
    return CryptoCurrencyPosition(
        id=_entry(number),
        symbol=symbol,
        amount=d(amount),
        type=fields.pop("type", CryptoCurrencyType.NATIVE),
        **fields,
    )


ASSETS = [
    CryptoAsset(
        id=ASSET_FIXTURE,
        name="Fixture Coin",
        symbol="FXC",
        icon_urls=["https://example.invalid/fxc.png", "https://example.invalid/2.png"],
        external_ids={"COINGECKO": "fixture-coin", "CRYPTOCOMPARE": "FXC"},
    ),
    CryptoAsset(
        id=ASSET_BARE,
        name="Bare Token",
        symbol="BARE",
        icon_urls=None,
        external_ids={},
    ),
]

REAL_POSITIONS = [
    # Trade Republic, main account: an older position, then the latest one.
    _position(
        1,
        TR,
        "2026-10-01T09:00:00+02:00",
        {ProductType.ACCOUNT: Accounts([_account(1, "999")])},
        account=EA_TR_MAIN,
    ),
    _position(
        2,
        TR,
        "2026-11-17T08:30:00.123456+01:00",
        {
            ProductType.ACCOUNT: Accounts(
                [
                    _account(
                        2,
                        "1234.56",
                        name="Cash",
                        interest=d("0.02"),
                        retained=d("0"),
                        pending_transfers=d("-12.5"),
                    ),
                    _account(3, "-0.5", AccountType.BROKERAGE),
                ]
            ),
            ProductType.STOCK_ETF: StockInvestments(
                [
                    StockDetail(
                        id=_entry(4),
                        name="ACME",
                        ticker="ACM",
                        isin="US0000000001",
                        shares=d("10"),
                        market_value=d("1500.5"),
                        currency="EUR",
                        type=EquityType.STOCK,
                        initial_investment=d("1000"),
                        average_buy_price=d("100"),
                        market="XETRA",
                        subtype="COMMON",
                        issuer="ACME Inc",
                    ),
                    StockDetail(
                        id=_entry(5),
                        name="World ETF",
                        ticker="WRLD",
                        isin="IE0000000002",
                        shares=d("3"),
                        market_value=d("300"),
                        currency="USD",
                        type=EquityType.ETF,
                        initial_investment=d("250"),
                        info_sheet_url="https://example.invalid/kid.pdf",
                    ),
                ]
            ),
            ProductType.FUND: FundInvestments(
                [
                    FundDetail(
                        id=_entry(6),
                        name="Global Fund",
                        isin="LU0000000003",
                        market=None,
                        shares=d("3.333"),
                        market_value=d("4000.01"),
                        currency="EUR",
                        type=FundType.MUTUAL_FUND,
                        initial_investment=d("3500"),
                        average_buy_price=d("1050.105010501050105010501050"),
                        asset_type=AssetType.EQUITY,
                        issuer="Fund Co",
                    )
                ]
            ),
            ProductType.CRYPTO: CryptoCurrencies(
                [
                    CryptoCurrencyWallet(
                        assets=[
                            _crypto(
                                7,
                                "FXC",
                                "0.12345678",
                                name="Fixture Coin",
                                crypto_asset=ASSETS[0],
                                market_value=d("1234.5"),
                                currency="EUR",
                                initial_investment=d("1000"),
                                average_buy_price=d("8100.0081"),
                                investment_currency="EUR",
                            )
                        ]
                    )
                ]
            ),
        },
        account=EA_TR_MAIN,
    ),
    # Trade Republic, second account, with a naive time.
    _position(
        3,
        TR,
        "2026-11-16T10:00:00",
        {
            ProductType.ACCOUNT: Accounts(
                [_account(8, "50000", AccountType.SAVINGS, name="Tagesgeld")]
            )
        },
        account=EA_TR_SECOND,
    ),
    # Trade Republic, the deleted account: not shown.
    _position(
        4,
        TR,
        "2026-11-18T07:00:00+01:00",
        {ProductType.ACCOUNT: Accounts([_account(9, "7")])},
        account=EA_TR_DELETED,
    ),
    # Binance: crypto in an exchange account, and derivatives.
    _position(
        5,
        BIN,
        "2026-11-17T23:59:59+00:00",
        {
            ProductType.CRYPTO: CryptoCurrencies(
                [
                    CryptoCurrencyWallet(
                        assets=[
                            _crypto(
                                10,
                                "BNFCR",
                                "25",
                                name="Binance Futures Credit",
                                crypto_asset=CryptoAsset(
                                    id=ASSET_BNFCR,
                                    name="Binance Futures Credit",
                                    symbol="BNFCR",
                                    icon_urls=["/icons/binance-dark.png"],
                                    external_ids={},
                                ),
                                currency="USD",
                            ),
                            _crypto(
                                11,
                                "ETH",
                                "1.5",
                                name="Ether",
                                chain="Ethereum",
                                protocol="Lido",
                                position_type=CryptoPositionType.STAKED,
                                market_value=d("0"),
                                currency="EUR",
                            ),
                            _crypto(
                                12,
                                "USDC",
                                "100",
                                type=CryptoCurrencyType.TOKEN,
                                contract_address="0xFixtureContract",
                                chain="base",
                                crypto_asset=ASSETS[1],
                                average_buy_price=d("0.95"),
                                investment_currency="USD",
                            ),
                        ]
                    )
                ]
            ),
            ProductType.DERIVATIVE: DerivativePositions(
                [
                    DerivativeDetail(
                        id=_entry(13),
                        symbol="BTCUSDT",
                        underlying_asset=ProductType.CRYPTO,
                        contract_type=DerivativeContractType.PERPETUAL,
                        direction=PositionDirection.LONG,
                        size=d("0.01"),
                        entry_price=d("65000.5"),
                        currency="USDT",
                        mark_price=d("66000"),
                        market_value=d("660"),
                        unrealized_pnl=d("9.995"),
                        leverage=d("10"),
                        margin=d("66"),
                        margin_type=MarginType.CROSS,
                        liquidation_price=d("59000"),
                        name="BTC Perp",
                        initial_investment=d("650.005"),
                    ),
                    DerivativeDetail(
                        id=_entry(14),
                        symbol="DAX KO",
                        underlying_asset=ProductType.STOCK_ETF,
                        contract_type=DerivativeContractType.KNOCK_OUT,
                        direction=PositionDirection.SHORT,
                        size=d("100"),
                        entry_price=d("1.23"),
                        currency="EUR",
                        isin="DE000KO00001",
                        strike_price=d("19000"),
                        knock_out_price=d("19500"),
                        ratio=d("0.01"),
                        issuer="Some Bank",
                        underlying_symbol="DAX",
                        underlying_isin="DE0008469008",
                        expiry=date(2027, 3, 26),
                    ),
                ]
            ),
        },
        account=EA_BINANCE,
    ),
    # A bank linked through GoCardless: an older position, then the latest one.
    _position(
        6,
        EXT_LINKED,
        "2026-11-01T00:00:00+01:00",
        {ProductType.ACCOUNT: Accounts([_account(15, "1")])},
    ),
    _position(
        7,
        EXT_LINKED,
        "2026-11-18T06:00:00+01:00",
        {
            ProductType.ACCOUNT: Accounts(
                [_account(16, "2500.75", name="Giro", iban="XX00TEST0000000001")]
            ),
            ProductType.CARD: Cards(
                [
                    Card(
                        id=_entry(17),
                        currency="EUR",
                        type=CardType.CREDIT,
                        used=d("120.40"),
                        limit=d("2000"),
                        name="Visa",
                        ending="1234",
                        related_account=_entry(16),
                    ),
                    Card(
                        id=_entry(18),
                        currency="EUR",
                        type=CardType.DEBIT,
                        used=d("0"),
                        active=False,
                        ending=987,
                    ),
                ]
            ),
            ProductType.LOAN: Loans(
                [
                    # A mortgage with every field; its next payment is stored.
                    _loan(
                        19,
                        "2020-01-15",
                        "2045-01-15",
                        type=LoanType.MORTGAGE,
                        name="Home",
                        interest_type=InterestType.MIXED,
                        installment_frequency=InstallmentFrequency.MONTHLY,
                        installment_interests=d("200.25"),
                        fixed_interest_rate=d("0.0199"),
                        next_payment_date=date(2026, 12, 15),
                        euribor_rate=d("0.031"),
                        fixed_years=10,
                        unpaid=d("12.5"),
                    ),
                    # Created on the 31st: the next payment moves to the 28th.
                    _loan(20, "2026-01-31", "2030-01-31"),
                    # Matured: no next payment.
                    _loan(
                        21,
                        "2010-05-01",
                        "2026-11-18",
                        installment_frequency=InstallmentFrequency.QUARTERLY,
                        principal_outstanding=d("0"),
                    ),
                    # Starts later: the creation is the next payment.
                    _loan(22, "2027-03-01", "2032-03-01", unpaid=d("0")),
                    # The next monthly date is after the maturity.
                    _loan(
                        23,
                        "2026-01-25",
                        "2026-11-20",
                        interest_type=InterestType.VARIABLE,
                    ),
                ]
            ),
            ProductType.DEPOSIT: Deposits(
                [
                    Deposit(
                        id=_entry(24),
                        name="Festgeld",
                        amount=d("10000"),
                        currency="EUR",
                        interest_rate=d("0.03"),
                        creation=datetime.fromisoformat("2026-02-01T09:00:00+01:00"),
                        maturity=date(2027, 2, 1),
                        expected_interests=d("300"),
                    )
                ]
            ),
            ProductType.CREDIT: Credits(
                [
                    CreditDetail(
                        id=_entry(25),
                        currency="EUR",
                        credit_limit=d("5000"),
                        drawn_amount=d("1200.5"),
                        interest_rate=d("0.089"),
                        name="Line",
                        pledged_amount=d("3000"),
                        creation=date(2025, 6, 1),
                    ),
                    CreditDetail(
                        id=_entry(26),
                        currency="USD",
                        credit_limit=d("100"),
                        drawn_amount=d("0"),
                        interest_rate=d("0"),
                    ),
                ]
            ),
        },
    ),
    # A bank whose link lapsed: factoring, real estate and crowdlending.
    _position(
        8,
        EXT_UNLINKED,
        "2026-11-10T12:00:00+01:00",
        {
            ProductType.FACTORING: FactoringInvestments(
                [
                    # Overdue: the late interest counts up to today.
                    FactoringDetail(
                        id=_entry(27),
                        name="Invoice A",
                        amount=d("500"),
                        currency="EUR",
                        interest_rate=d("0.08"),
                        start=datetime.fromisoformat("2026-06-01T10:00:00+02:00"),
                        maturity=date(2026, 10, 1),
                        type="INVOICE",
                        state="DELAYED",
                        late_interest_rate=d("0.12"),
                        profitability=d("0.5"),
                    ),
                    FactoringDetail(
                        id=_entry(28),
                        name="Invoice B",
                        amount=d("250.5"),
                        currency="EUR",
                        interest_rate=d("0.07"),
                        start=datetime.fromisoformat("2026-09-01T00:00:00"),
                        maturity=date(2027, 1, 15),
                        type="INVOICE",
                        state="ACTIVE",
                        last_invest_date=datetime.fromisoformat(
                            "2026-09-02T08:00:00+02:00"
                        ),
                        gross_interest_rate=d("0.0875"),
                        late_interest_rate=d("0.1"),
                        gross_late_interest_rate=d("0.125"),
                        profitability=d("0"),
                    ),
                ]
            ),
            ProductType.REAL_ESTATE_CF: RealEstateCFInvestments(
                [
                    # Past its maturity: the extension counts.
                    RealEstateCFDetail(
                        id=_entry(29),
                        name="Flats",
                        amount=d("1000"),
                        pending_amount=d("800"),
                        currency="EUR",
                        interest_rate=d("0.1"),
                        start=datetime.fromisoformat("2025-01-01T00:00:00+01:00"),
                        maturity=date(2026, 6, 30),
                        type="LENDING",
                        state="EXTENDED",
                        business_type="RESIDENTIAL",
                        extended_maturity=date(2027, 6, 30),
                        extended_interest_rate=d("0.12"),
                        profitability=d("1"),
                    ),
                    RealEstateCFDetail(
                        id=_entry(30),
                        name="Office",
                        amount=d("2000"),
                        pending_amount=d("0"),
                        currency="EUR",
                        interest_rate=d("0.09"),
                        start=datetime.fromisoformat("2026-03-15T12:30:00"),
                        maturity=date(2028, 3, 15),
                        type="EQUITY",
                        state="ACTIVE",
                        last_invest_date=datetime.fromisoformat(
                            "2026-03-16T00:00:00+01:00"
                        ),
                        profitability=d("0"),
                    ),
                ]
            ),
            ProductType.CROWDLENDING: Crowdlending(
                id=_entry(31),
                total=d("1500.25"),
                weighted_interest_rate=d("0.1123"),
                currency="EUR",
                distribution={
                    "current": 1400.25,
                    "late": 0,
                    "loans": 37,
                    "default": {"amount": 100, "share": 0.0666},
                    "tags": ["a", "ü"],
                },
            ),
        },
    ),
    # A bank never linked, so disabled: not shown.
    _position(
        9,
        EXT_NEVER,
        "2026-11-18T00:00:00+01:00",
        {ProductType.ACCOUNT: Accounts([_account(32, "3")])},
    ),
    # Wallets: an HD wallet and a paper wallet.
    _position(
        10,
        BTC,
        "2026-11-18T05:00:00+01:00",
        {
            ProductType.CRYPTO: CryptoCurrencies(
                [
                    CryptoCurrencyWallet(
                        id=W_BTC_HD,
                        assets=[
                            _crypto(
                                33,
                                "BTC",
                                "0.5",
                                name="Bitcoin",
                                market_value=d("30000"),
                                currency="EUR",
                            )
                        ],
                    ),
                    CryptoCurrencyWallet(
                        id=W_BTC_PAPER,
                        assets=[_crypto(34, "BTC", "0.00000001", name="Bitcoin")],
                    ),
                ]
            )
        },
    ),
    _position(
        11,
        ETH,
        "2026-11-18T05:00:00+01:00",
        {
            ProductType.CRYPTO: CryptoCurrencies(
                [
                    CryptoCurrencyWallet(
                        id=W_ETH,
                        assets=[
                            _crypto(35, "ETH", "2", name="Ether", chain="ethereum"),
                            _crypto(
                                36,
                                "FXC",
                                "1000000",
                                type=CryptoCurrencyType.TOKEN,
                                contract_address="0xabc",
                                chain="Polygon",
                                crypto_asset=ASSETS[0],
                                icon_url="https://example.invalid/token.png",
                            ),
                        ],
                    )
                ]
            )
        },
    ),
    # Commodities, from the internal source.
    _position(
        12,
        COMMODITY,
        "2026-11-15T10:00:00+01:00",
        {
            ProductType.COMMODITY: Commodities(
                [
                    Commodity(
                        id=_entry(37),
                        name="Gold bar",
                        type=CommodityType.GOLD,
                        amount=d("31.1034768"),
                        unit=WeightUnit.GRAM,
                        market_value=d("2500"),
                        currency="EUR",
                        initial_investment=d("2000"),
                        average_buy_price=d("64.3"),
                    ),
                    Commodity(
                        id=_entry(38),
                        name="Silver",
                        type=CommodityType.SILVER,
                        amount=d("10"),
                        unit=WeightUnit.TROY_OUNCE,
                        market_value=d("280.5"),
                        currency="USD",
                    ),
                ]
            )
        },
    ),
]

MANUAL_POSITIONS = [
    # The manual bank in the last import: tracked loan and stock, a portfolio with
    # its cash account, a fund in it, a card on the account.
    _position(
        20,
        MANUAL_BANK,
        "2026-11-10T12:00:00+01:00",
        {
            ProductType.ACCOUNT: Accounts(
                [_account(40, "321.09", name="Cash account")]
            ),
            ProductType.CARD: Cards(
                [
                    Card(
                        id=_entry(41),
                        currency="EUR",
                        type=CardType.DEBIT,
                        used=d("5"),
                        related_account=_entry(40),
                    )
                ]
            ),
            ProductType.LOAN: Loans(
                [
                    _loan(
                        42,
                        "2024-02-29",
                        "2034-02-28",
                        name="Car",
                        installment_frequency=InstallmentFrequency.MONTHLY,
                        loan_amount=d("20000"),
                        principal_outstanding=d("15000.333"),
                    )
                ]
            ),
            ProductType.STOCK_ETF: StockInvestments(
                [
                    StockDetail(
                        id=_entry(43),
                        name="Tracked",
                        ticker="TRK",
                        isin="DE0000000004",
                        shares=d("7"),
                        market_value=d("700"),
                        currency="EUR",
                        type=EquityType.STOCK,
                        average_buy_price=d("90"),
                        market="",
                    )
                ]
            ),
            ProductType.FUND_PORTFOLIO: FundPortfolios(
                [
                    FundPortfolio(
                        id=_entry(44),
                        name="Pension",
                        currency="EUR",
                        initial_investment=d("5000"),
                        market_value=d("5500.5"),
                        account_id=_entry(40),
                    ),
                    FundPortfolio(id=_entry(45), name="Bare"),
                ]
            ),
            ProductType.FUND: FundInvestments(
                [
                    FundDetail(
                        id=_entry(46),
                        name="Pension Fund",
                        isin="LU0000000005",
                        market="Frankfurt",
                        shares=d("12"),
                        market_value=d("5500.5"),
                        currency="EUR",
                        type=FundType.PENSION_FUND,
                        initial_investment=d("5000"),
                        portfolio=FundPortfolio(id=_entry(44), name="Pension"),
                    )
                ]
            ),
        },
        source=DataSource.MANUAL,
    ),
    # Trade Republic also has a manual position in the last import.
    _position(
        21,
        TR,
        "2026-11-10T12:00:00+01:00",
        {ProductType.ACCOUNT: Accounts([_account(47, "10", name="Manual cash")])},
        source=DataSource.MANUAL,
    ),
    # The manual wallet in the last import.
    _position(
        22,
        MANUAL_WALLET,
        "2026-11-10T12:00:00+01:00",
        {
            ProductType.CRYPTO: CryptoCurrencies(
                [
                    CryptoCurrencyWallet(
                        id=W_COLD,
                        assets=[_crypto(48, "BTC", "1", name="Bitcoin")],
                    )
                ]
            )
        },
        source=DataSource.MANUAL,
    ),
    # Only in an older import: not shown.
    _position(
        23,
        MANUAL_OLD,
        "2026-10-01T12:00:00+02:00",
        {ProductType.ACCOUNT: Accounts([_account(49, "11")])},
        source=DataSource.MANUAL,
    ),
]

MANUAL_DATA = [
    ManualPositionData(
        entry_id=_entry(42),
        global_position_id=_gp(20),
        product_type=ProductType.LOAN,
        data=ManualEntryData(track=True),
    ),
    ManualPositionData(
        entry_id=_entry(43),
        global_position_id=_gp(20),
        product_type=ProductType.STOCK_ETF,
        data=ManualEntryData(tracker_key="TRK.DE"),
    ),
    ManualPositionData(
        entry_id=_entry(46),
        global_position_id=_gp(20),
        product_type=ProductType.FUND,
        data=ManualEntryData(),
    ),
]


def _import(import_id, gp, when, feature, entity_id):
    return VirtualDataImport(
        import_id=import_id,
        global_position_id=gp,
        source=VirtualDataSource.MANUAL,
        date=datetime.fromisoformat(when),
        feature=feature,
        entity_id=entity_id,
    )


OLD = "2026-10-01T12:00:00+02:00"
LAST = "2026-11-10T12:00:00+01:00"
IMPORTS = [
    _import(IMPORT_OLD, _gp(23), OLD, Feature.POSITION, MANUAL_OLD),
    _import(IMPORT_OLD, None, OLD, Feature.TRANSACTIONS, MANUAL_OLD),
    _import(IMPORT_LAST, _gp(20), LAST, Feature.POSITION, MANUAL_BANK),
    _import(IMPORT_LAST, None, LAST, Feature.TRANSACTIONS, MANUAL_BANK),
    _import(IMPORT_LAST, None, LAST, Feature.AUTO_CONTRIBUTIONS, MANUAL_BANK),
    _import(IMPORT_LAST, _gp(21), LAST, Feature.POSITION, TR),
    _import(IMPORT_LAST, _gp(22), LAST, Feature.POSITION, MANUAL_WALLET),
]

WALLETS = [
    (
        CryptoWallet(
            id=W_BTC_HD,
            entity_id=BTC,
            addresses=[],
            name="Ledger",
            address_source=AddressSource.DERIVED,
            hd_wallet=None,
        ),
        HDWallet(
            xpub="xpub-fixture-not-a-key",
            addresses=[
                HDAddress(
                    address="bc1-fixture-derived",
                    index=0,
                    change=0,
                    path="m/84'/0'/0'/0/0",
                    pubkey="fixture-pubkey",
                    balance=d("0.5"),
                )
            ],
            script_type=ScriptType.P2WPKH,
            coin_type=CoinType.BITCOIN,
        ),
    ),
    (
        CryptoWallet(
            id=W_BTC_PAPER,
            entity_id=BTC,
            addresses=["bc1-fixture-a", "bc1-fixture-b"],
            name="Paper",
            address_source=AddressSource.MANUAL,
            hd_wallet=None,
        ),
        None,
    ),
    (
        CryptoWallet(
            id=W_ETH,
            entity_id=ETH,
            addresses=["0xfixture1"],
            name="Main ETH",
            address_source=AddressSource.MANUAL,
            hd_wallet=None,
            include_wallet_tokens=True,
        ),
        None,
    ),
    (
        CryptoWallet(
            id=W_COLD,
            entity_id=MANUAL_WALLET,
            addresses=["cold-fixture-1"],
            name="Cold",
            address_source=AddressSource.MANUAL,
            hd_wallet=None,
        ),
        None,
    ),
]

CREATED = datetime.fromisoformat("2026-01-01T10:00:00+01:00")
ACCOUNTS = [
    EntityAccount(id=EA_TR_MAIN, entity_id=TR, created_at=CREATED, name="Main"),
    EntityAccount(id=EA_TR_SECOND, entity_id=TR, created_at=CREATED),
    EntityAccount(id=EA_TR_DELETED, entity_id=TR, created_at=CREATED, name="Old"),
    EntityAccount(id=EA_BINANCE, entity_id=BIN, created_at=CREATED, name="Spot"),
]

# Logins: (account, entity, expiration as stored or None).
LOGINS = [
    (EA_TR_MAIN, TR, datetime.fromisoformat("2999-01-01T00:00:00+00:00")),
    (EA_TR_SECOND, TR, datetime.fromisoformat("2020-01-01T00:00:00+01:00")),
    (EA_TR_DELETED, TR, None),
    (EA_BINANCE, BIN, datetime.fromisoformat("2021-06-01T12:00:00-05:00")),
]

FETCHES = [
    FetchRecord(
        TR,
        Feature.POSITION,
        datetime.fromisoformat("2026-11-17T08:30:00+01:00"),
        EA_TR_MAIN,
    ),
    FetchRecord(
        TR,
        Feature.POSITION,
        datetime.fromisoformat("2026-11-16T10:00:00"),
        EA_TR_SECOND,
    ),
    FetchRecord(
        TR,
        Feature.TRANSACTIONS,
        datetime.fromisoformat("2026-11-17T08:31:00.5+01:00"),
        EA_TR_MAIN,
    ),
    FetchRecord(
        BIN,
        Feature.POSITION,
        datetime.fromisoformat("2026-11-17T23:59:59+00:00"),
        EA_BINANCE,
    ),
    FetchRecord(
        EXT_LINKED,
        Feature.POSITION,
        datetime.fromisoformat("2026-11-18T06:00:00+01:00"),
    ),
    FetchRecord(
        EXT_NEVER, Feature.POSITION, datetime.fromisoformat("2026-11-18T00:00:00+01:00")
    ),
    FetchRecord(
        BTC, Feature.POSITION, datetime.fromisoformat("2026-11-18T05:00:00+01:00")
    ),
    FetchRecord(
        MANUAL_BANK,
        Feature.POSITION,
        datetime.fromisoformat("2026-11-01T00:00:00+01:00"),
    ),
]


async def _insert_entities(client, entities):
    repository = EntitySQLRepository(client)
    for entity in entities:
        await repository.insert(entity)


async def fill(client):
    await _insert_entities(client, OWN_ENTITIES)
    accounts = EntityAccountRepository(client)
    for account in ACCOUNTS:
        await accounts.create(account)
    async with client.tx() as cursor:
        await cursor.execute(
            "UPDATE entity_accounts SET deleted_at = ? WHERE id = ?",
            ("2026-06-01T00:00:00+00:00", str(EA_TR_DELETED)),
        )
    credentials = CredentialsRepository(client)
    for account_id, entity_id, expiration in LOGINS:
        # The credentials stay empty; the routes never read them.
        await credentials.save(account_id, entity_id, {})
        if expiration is not None:
            await credentials.update_expiration(account_id, expiration)
    await LastFetchesRepository(client).save(FETCHES)

    integrations = ExternalIntegrationRepository(client)
    await integrations.activate(
        ExternalIntegrationId.GOCARDLESS,
        {"secret_id": "fixture-id", "secret_key": "fixture-key"},
    )
    await integrations.activate(
        ExternalIntegrationId.ENABLE_BANKING,
        {"application_id": "fixture-app", "private_key": "fixture-key"},
    )
    await integrations.expire(ExternalIntegrationId.ENABLE_BANKING)
    await integrations.activate(ExternalIntegrationId.ETHERSCAN, {"api_key": "fixture"})
    await integrations.activate(
        ExternalIntegrationId.OPENAI_COMPATIBLE, {"base_url": "http://localhost"}
    )

    external = ExternalEntityRepository(client)
    await external.upsert(
        ExternalEntity(
            id=_id("ee000000", 1),
            entity_id=EXT_LINKED,
            status=ExternalEntityStatus.LINKED,
            provider=ExternalIntegrationId.GOCARDLESS,
            date=datetime.fromisoformat("2026-05-01T10:00:00+02:00"),
            provider_instance_id="fixture-instance",
            payload={"requisition": "fixture-requisition"},
        )
    )
    await external.upsert(
        ExternalEntity(
            id=_id("ee000000", 2),
            entity_id=EXT_UNLINKED,
            status=ExternalEntityStatus.UNLINKED,
            provider=ExternalIntegrationId.ENABLE_BANKING,
            date=datetime.fromisoformat("2026-04-01T10:00:00"),
        )
    )

    wallets = CryptoWalletRepository(client)
    for wallet, hd_wallet in WALLETS:
        await wallets.insert(wallet)
        if hd_wallet is not None:
            await wallets.insert_hd_wallet(wallet.id, hd_wallet)
            await wallets.insert_hd_addresses(wallet.id, hd_wallet.addresses)

    assets = CryptoAssetRegistryRepository(client)
    for asset in ASSETS:
        await assets.save(asset)
    async with client.tx() as cursor:
        # Stored values the reader treats as empty.
        await cursor.execute(
            "INSERT INTO crypto_assets (id, name, symbol, icon_urls, external_ids) "
            "VALUES (?, ?, ?, ?, ?)",
            (str(ASSET_FALSY), "Falsy", "FLS", "[]", "{}"),
        )

    positions = PositionSQLRepository(client)
    for position in REAL_POSITIONS + MANUAL_POSITIONS:
        await positions.save(position)
    await ManualPositionDataSQLRepository(client).save(MANUAL_DATA)
    await VirtualImportRepository(client).insert(IMPORTS)
    async with client.tx() as cursor:
        # A position of the falsy asset, and a chain stored before the writer
        # normalized chains.
        await cursor.execute(
            "UPDATE crypto_currency_positions SET crypto_asset_id = ?, chain = ? "
            "WHERE id = ?",
            (str(ASSET_FALSY), " Arbitrum ", str(_entry(34))),
        )
    # Imported here: the ledger reads this module's entities and accounts.
    from db_routes import ledger

    await ledger.fill(client)


# Every table a scenario writes, with the columns whose values the writer takes
# from the clock or generates at random.
TABLES = {
    "entities": (),
    "entity_accounts": (),
    "entity_credentials": ("created_at", "last_used_at"),
    "last_fetches": ("id",),
    "external_integrations": (),
    "external_entities": (),
    "crypto_wallets": ("created_at",),
    "crypto_wallet_addresses": (),
    "hd_wallet": (),
    "hd_addresses": ("id",),
    "crypto_assets": (),
    "global_positions": (),
    "account_positions": (),
    "card_positions": (),
    "loan_positions": (),
    "stock_positions": (),
    "fund_portfolios": (),
    "fund_positions": (),
    "factoring_positions": (),
    "real_estate_cf_positions": (),
    "deposit_positions": (),
    "crowdlending_positions": (),
    "crypto_currency_positions": (),
    "crypto_currency_initial_investments": ("id",),
    "commodity_positions": (),
    "derivative_positions": (),
    "credit_positions": (),
    "manual_position_data": (),
    "virtual_data_imports": ("id",),
    # The ledger (ledger.py).
    "account_transactions": ("created_at",),
    "investment_transactions": ("created_at",),
    "investment_historic": ("created_at",),
    "investment_historic_txs": (),
    "labels": (),
    "labeling_rules": (),
    "account_transaction_labels": (),
    "account_transfer_pairs": (),
    "periodic_contributions": ("created_at",),
    "periodic_flows": (),
    "pending_flows": (),
}


def _normalize(connection, table, columns, rows):
    """The migrations seed crypto assets, labels and labeling rules with new ids;
    compare only those the scenarios write and the one asset the migrations seed
    with a fixed id."""
    from db_routes import ledger

    index = columns.index("id") if "id" in columns else None
    if table == "crypto_assets":
        return [row for row in rows if row[index] in FIXED_ASSETS]
    if table == "labels":
        return [row for row in rows if row[index] in ledger.OWN_LABELS]
    if table == "labeling_rules":
        return [row for row in rows if row[index] == str(ledger.RULE)]
    return rows


PORTFOLIO = Scenario("portfolio", fill, TABLES, _normalize)


# --- The invalid database ---------------------------------------------------


def _invalid_entity(number: int) -> UUID:
    return _id("f2000000", number)


# One linked entity per value Python reads differently or fails on; each has a
# position with one product whose row the fill changes afterwards.
INVALID_CASES = [
    # (entity number, description, product, SQL changing the row)
    (0, "nothing unusual", None, None),
    (
        1,
        "an amount that is not a number",
        "account",
        "UPDATE account_positions SET total = 'NaN' WHERE global_position_id = ?",
    ),
    (
        2,
        "an amount beyond the range of a float",
        "account",
        "UPDATE account_positions SET total = '1e400' WHERE global_position_id = ?",
    ),
    (
        3,
        "an expiry as an ISO week date",
        "derivative",
        "UPDATE derivative_positions SET expiry = '2027-W12-5' WHERE global_position_id = ?",
    ),
    (
        4,
        "a related account in upper case",
        "card",
        # The card follows the account's id (ON UPDATE CASCADE).
        "UPDATE account_positions SET id = upper(id) WHERE global_position_id = ?",
    ),
    (
        5,
        "an unknown loan type",
        "loan",
        "UPDATE loan_positions SET type = 'BOGUS' WHERE global_position_id = ?",
    ),
    (
        6,
        "a distribution that is a list",
        "crowdlending",
        "UPDATE crowdlending_positions SET distribution = '[1, 2]' WHERE global_position_id = ?",
    ),
    (
        7,
        "icon URLs that are an object",
        "crypto",
        "UPDATE crypto_assets SET icon_urls = '{\"a\": 1}' WHERE id = ?",
    ),
    (
        8,
        "a position time Python cannot read",
        "account",
        "UPDATE global_positions SET date = 'yesterday' WHERE id = ?",
    ),
    (
        9,
        "fixed years in words",
        "loan",
        "UPDATE loan_positions SET fixed_years = 'five' WHERE global_position_id = ?",
    ),
    (
        10,
        "an investment without its currency",
        "crypto_investment",
        "UPDATE crypto_currency_initial_investments SET currency = '' WHERE crypto_currency_position IN (SELECT id FROM crypto_currency_positions WHERE global_position_id = ?)",
    ),
    (
        11,
        "a distribution with a float beyond the range",
        "crowdlending",
        "UPDATE crowdlending_positions SET distribution = '{\"a\": 1e400}' WHERE global_position_id = ?",
    ),
    (
        12,
        "an amount with surrounding whitespace and underscores",
        "account",
        "UPDATE account_positions SET total = ' 1_000.5 ' WHERE global_position_id = ?",
    ),
    (
        13,
        "a creation time with a space and Z",
        "loan",
        "UPDATE loan_positions SET creation = '2026-01-31 10:00:00Z' WHERE global_position_id = ?",
    ),
]


def _invalid_products(number, product):
    entry = 100 + number
    if product == "account":
        return {ProductType.ACCOUNT: Accounts([_account(entry, "1")])}
    if product == "derivative":
        return {
            ProductType.DERIVATIVE: DerivativePositions(
                [
                    DerivativeDetail(
                        id=_entry(entry),
                        symbol="X",
                        underlying_asset=ProductType.STOCK_ETF,
                        contract_type=DerivativeContractType.WARRANT,
                        direction=PositionDirection.LONG,
                        size=d("1"),
                        entry_price=d("1"),
                        currency="EUR",
                        expiry=date(2027, 3, 26),
                    )
                ]
            )
        }
    if product == "card":
        return {
            ProductType.ACCOUNT: Accounts([_account(entry + 50, "1")]),
            ProductType.CARD: Cards(
                [
                    Card(
                        id=_entry(entry),
                        currency="EUR",
                        type=CardType.CREDIT,
                        used=d("1"),
                        related_account=_entry(entry + 50),
                    )
                ]
            ),
        }
    if product == "loan":
        return {
            ProductType.LOAN: Loans(
                [_loan(entry, "2026-01-31", "2030-01-31", fixed_years=5)]
            )
        }
    if product == "crowdlending":
        return {
            ProductType.CROWDLENDING: Crowdlending(
                id=_entry(entry),
                total=d("1"),
                weighted_interest_rate=d("0.1"),
                currency="EUR",
                distribution={"a": 1},
            )
        }
    if product == "crypto":
        return {
            ProductType.CRYPTO: CryptoCurrencies(
                [
                    CryptoCurrencyWallet(
                        assets=[
                            _crypto(
                                entry,
                                "INV",
                                "1",
                                crypto_asset=CryptoAsset(
                                    id=INVALID_ASSET,
                                    name="Invalid",
                                    symbol="INV",
                                    icon_urls=["x"],
                                    external_ids={},
                                ),
                            )
                        ]
                    )
                ]
            )
        }
    if product == "crypto_investment":
        return {
            ProductType.CRYPTO: CryptoCurrencies(
                [
                    CryptoCurrencyWallet(
                        assets=[
                            _crypto(
                                entry,
                                "INV",
                                "2",
                                initial_investment=d("10"),
                                average_buy_price=d("5"),
                                investment_currency="EUR",
                            )
                        ]
                    )
                ]
            )
        }
    raise ValueError(product)


async def fill_invalid(client):
    entities = [
        Entity(
            id=_invalid_entity(number),
            name=f"Invalid {number}",
            natural_id=None,
            type=EntityType.FINANCIAL_INSTITUTION,
            origin=EntityOrigin.EXTERNALLY_PROVIDED,
            icon_url=None,
        )
        for number, *_ in INVALID_CASES
    ]
    await _insert_entities(client, entities)
    external = ExternalEntityRepository(client)
    for number, *_ in INVALID_CASES:
        await external.upsert(
            ExternalEntity(
                id=_id("ee000000", 100 + number),
                entity_id=_invalid_entity(number),
                status=ExternalEntityStatus.LINKED,
                provider=ExternalIntegrationId.GOCARDLESS,
                date=datetime.fromisoformat("2026-05-01T10:00:00+02:00"),
            )
        )
    await CryptoAssetRegistryRepository(client).save(
        CryptoAsset(
            id=INVALID_ASSET,
            name="Invalid",
            symbol="INV",
            icon_urls=["x"],
            external_ids={},
        )
    )
    positions = PositionSQLRepository(client)
    for number, _, product, _ in INVALID_CASES:
        position = GlobalPosition(
            id=_gp(100 + number),
            entity=Entity(
                id=_invalid_entity(number),
                name=f"Invalid {number}",
                natural_id=None,
                type=EntityType.FINANCIAL_INSTITUTION,
                origin=EntityOrigin.EXTERNALLY_PROVIDED,
                icon_url=None,
            ),
            date=datetime.fromisoformat("2026-11-17T10:00:00+01:00"),
            products=_invalid_products(number, product or "account"),
        )
        await positions.save(position)
    async with client.tx() as cursor:
        for number, _, product, sql in INVALID_CASES:
            if sql is None:
                continue
            target = (
                str(INVALID_ASSET) if product == "crypto" else str(_gp(100 + number))
            )
            await cursor.execute(sql, (target,))
        # The entities route: a login whose expiration has no offset, which Python
        # cannot compare with the time now.
        await cursor.execute(
            "INSERT INTO entity_accounts (id, name, entity_id, created_at, deleted_at) "
            "VALUES (?, ?, ?, ?, NULL)",
            (str(EA_TR_MAIN), "Main", str(TR), CREATED.isoformat()),
        )
        await cursor.execute(
            "INSERT INTO entity_credentials (entity_account_id, entity_id, credentials, "
            "created_at, last_used_at, expiration) VALUES (?, ?, ?, ?, NULL, ?)",
            (
                str(EA_TR_MAIN),
                str(TR),
                "{}",
                CREATED.isoformat(),
                "2020-01-01T00:00:00",
            ),
        )
        # The integrations route: an integration without a payload schema.
        await cursor.execute(
            "INSERT INTO external_integrations (id, name, type, status, payload) "
            "VALUES (?, ?, ?, ?, NULL)",
            ("COINGECKO", "CoinGecko", "CRYPTO_MARKET_PROVIDER", "OFF"),
        )
    # The transactions and history routes (ledger.py).
    from db_routes import ledger

    await ledger.fill_invalid(client)


INVALID_TABLES = {
    "entities": (),
    "entity_accounts": (),
    "entity_credentials": (),
    "external_integrations": (),
    "external_entities": (),
    "crypto_assets": (),
    "global_positions": (),
    "account_positions": (),
    "card_positions": (),
    "loan_positions": (),
    "derivative_positions": (),
    "crowdlending_positions": (),
    "crypto_currency_positions": (),
    "crypto_currency_initial_investments": ("id",),
    # The ledger (ledger.py).
    "account_transactions": ("created_at",),
    "investment_transactions": ("created_at",),
    "investment_historic": ("created_at",),
    "investment_historic_txs": (),
    "account_transaction_labels": (),
    "labels": (),
}

PORTFOLIO_INVALID = Scenario(
    "portfolio_invalid", fill_invalid, INVALID_TABLES, _normalize
)


def invalid_entity(number: int) -> str:
    return str(_invalid_entity(number))
