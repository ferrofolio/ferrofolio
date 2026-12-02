# SPDX-License-Identifier: AGPL-3.0-only
"""The timelines: GET /api/v1/networth-timeline and GET /api/v1/gains-timeline.

The timelines database holds what the dashboard's charts read over most of a
year up to TODAY:

- the snapshots of a broker account with stocks in two currencies, funds in two
  portfolios, a deposit, a factoring investment and a real estate crowdfunding
  project; between them a purchase, a partial and a full sale, a split with a
  stored ratio, dividends (one before the stock was ever held), a custody fee,
  and a switch from one fund into another that a snapshot shows on the day it
  arrives;
  a second account of the broker that was deleted, a loan account whose
  mortgage is linked to a property, and stocks whose snapshots leave Python to
  ask its instrument providers (bought before their first snapshot, or a share
  count no transaction explains);
- a crypto exchange with a purchase, a swap of one coin into another and a
  token that moved to a new symbol under the same name (Python books both under
  the new one and replays the old purchase); a wallet entity with two wallets;
- three imports of manual positions: gold before the cut-off of the historic
  metal prices, gold and silver after it, and an import that declared nothing;
- the settlement of the factoring investment, stored with no settling
  transaction, and a duplicated factoring leg;
- a disabled entity with a position;
- stored net worth points, one of them for today and one with an integer in its
  breakdown, and a property valued on two dates with a mortgage whose loan
  position was opened after the purchase and snapshotted twice on one day.

Both convert with the stored exchange rates of the refresh Python makes when it
starts, against the fake upstream of the market data (market.WarmRates); the Rust
test refreshes against the same answers. The cases of the gains timeline select
assets, entities, ranges, accruals and modes, among them replays that need
instrument prices or splits, which come from the instrument providers on the
fake upstream (instrument_history.py) and are cached in the database as Python
caches them; Rust answers those too since slice P8b. The household and
portfolio databases add their own positions and properties. A second slice of
the gains timeline sets a source of historic metal prices (`METAL_RATES_URL`) on
the fake upstream, with which the commodities weighed before the cut-off are
revalued.
"""

from datetime import datetime
from uuid import UUID

from db_routes import household, portfolio
from db_routes import instrument_history, upstream
from db_routes import instrument_upstream as yi
from db_routes.harness import EMPTY, Scenario, Slice, case
from db_routes.market import WarmRates, warm_context

import application.use_cases.get_gains_timeline as gains_module
import application.use_cases.get_networth_timeline as networth_module
from application.use_cases.get_gains_timeline import GetGainsTimelineImpl
from application.use_cases.get_networth_timeline import GetNetworthTimelineImpl
from infrastructure.controller.routes.gains_timeline import gains_timeline
from infrastructure.controller.routes.networth_timeline import networth_timeline
from infrastructure.repository.entity.entity_repository import EntitySQLRepository
from infrastructure.repository.gains_timeline.gains_timeline_repository import (
    GainsTimelineSQLRepository,
)
from infrastructure.repository.instrument_history.instrument_price_history_repository import (
    InstrumentPriceHistorySQLRepository,
)
from infrastructure.repository.networth_timeline.networth_timeline_repository import (
    NetworthTimelineSQLRepository,
)
from infrastructure.repository.real_estate.real_estate_repository import (
    RealEstateRepository,
)

NETWORTH_PATH = "/api/v1/networth-timeline"
GAINS_PATH = "/api/v1/gains-timeline"
TODAY = portfolio.TODAY
TR = str(portfolio.TR)
BIN = str(portfolio.BIN)


def _id(prefix: str, number: int) -> str:
    return str(UUID(f"{prefix}-0000-4000-8000-{number:012d}"))


WALLET_ENTITY = _id("f3000000", 1)
VAULT = _id("f3000000", 2)
DISABLED = _id("f3000000", 3)
EA_BROKER = _id("ea300000", 1)
EA_OLD = _id("ea300000", 2)
EA_LOAN = _id("ea300000", 3)
EA_EXCHANGE = _id("ea300000", 4)
EA_DISABLED = _id("ea300000", 5)
WALLET_ONE = _id("c3000000", 1)
WALLET_TWO = _id("c3000000", 2)
RE_FLAT = _id("c3100000", 1)
CREATED = "2026-01-02T10:00:00+01:00"

ENTITIES = [
    (WALLET_ENTITY, "Kaltes Wallet", None, "CRYPTO_WALLET", "MANUAL", None),
    (VAULT, "Tresor", None, "COMMODITY", "MANUAL", None),
    (DISABLED, "Altdepot", None, "FINANCIAL_INSTITUTION", "MANUAL", None),
]
ACCOUNTS = [
    (EA_BROKER, "Depot", TR, CREATED, None),
    (EA_OLD, "Altes Depot", TR, CREATED, "2026-06-15T09:00:00+02:00"),
    (EA_LOAN, "Kredit", TR, CREATED, None),
    (EA_EXCHANGE, "Spot", BIN, CREATED, None),
    (EA_DISABLED, "Depot", DISABLED, CREATED, None),
]
WALLETS = [
    (WALLET_ONE, WALLET_ENTITY, "Ledger", "MANUAL", CREATED, 0),
    (WALLET_TWO, WALLET_ENTITY, "Trezor", "MANUAL", CREATED, 0),
]

# --- Positions -----------------------------------------------------------------

_position_numbers = iter(range(1, 100000))
_product_numbers = iter(range(1, 100000))
GLOBAL_POSITIONS: list[tuple] = []
PRODUCTS: list[tuple[str, tuple]] = []


def _gp(entity, account, when, source="REAL"):
    gp_id = _id("90300000", next(_position_numbers))
    GLOBAL_POSITIONS.append((gp_id, entity, when, source, account))
    return gp_id


def _product_id():
    return _id("91300000", next(_product_numbers))


def stock(gp, name, isin, shares, value, cost, currency="EUR", kind="STOCK"):
    PRODUCTS.append(
        (
            "INSERT INTO stock_positions (id, global_position_id, name, ticker, isin, "
            "market, shares, initial_investment, average_buy_price, market_value, "
            "currency, type) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            (
                _product_id(),
                gp,
                name,
                "",
                isin,
                "XETRA",
                shares,
                cost,
                "0",
                value,
                currency,
                kind,
            ),
        )
    )


def fund(gp, name, isin, shares, value, cost, portfolio_name=None):
    portfolio_id = None
    if portfolio_name is not None:
        portfolio_id = _product_id()
        PRODUCTS.append(
            (
                "INSERT INTO fund_portfolios (id, global_position_id, name, currency, "
                "initial_investment, market_value) VALUES (?, ?, ?, ?, ?, ?)",
                (portfolio_id, gp, portfolio_name, "EUR", None, None),
            )
        )
    PRODUCTS.append(
        (
            "INSERT INTO fund_positions (id, name, isin, market, shares, "
            "initial_investment, average_buy_price, market_value, currency, "
            "global_position_id, portfolio_id, asset_type, type) "
            "VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            (
                _product_id(),
                name,
                isin,
                None,
                shares,
                cost,
                "0",
                value,
                "EUR",
                gp,
                portfolio_id,
                "EQUITY",
                "MUTUAL_FUND",
            ),
        )
    )


def crypto(gp, name, symbol, amount, value, cost=None, wallet=None):
    position_id = _product_id()
    PRODUCTS.append(
        (
            "INSERT INTO crypto_currency_positions (id, global_position_id, wallet_id, "
            "name, symbol, amount, type, market_value, currency, contract_address, "
            "position_type) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            (
                position_id,
                gp,
                wallet,
                name,
                symbol,
                amount,
                "NATIVE",
                value,
                "EUR",
                None,
                "HOLDING",
            ),
        )
    )
    if cost is not None:
        PRODUCTS.append(
            (
                "INSERT INTO crypto_currency_initial_investments (id, "
                "crypto_currency_position, currency, initial_investment, "
                "average_buy_price) VALUES (?, ?, ?, ?, ?)",
                (_product_id(), position_id, "EUR", cost, "0"),
            )
        )


def commodity(gp, name, kind, amount, unit, value, cost):
    PRODUCTS.append(
        (
            "INSERT INTO commodity_positions (id, global_position_id, name, type, "
            "amount, unit, market_value, currency, initial_investment, "
            "average_buy_price) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            (_product_id(), gp, name, kind, amount, unit, value, "EUR", cost, None),
        )
    )


def deposit(gp):
    PRODUCTS.append(
        (
            "INSERT INTO deposit_positions (id, global_position_id, name, amount, "
            "currency, expected_interests, interest_rate, creation, maturity) "
            "VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            (
                _product_id(),
                gp,
                "Festgeld 6M",
                "5000",
                "EUR",
                "75",
                "0.03",
                "2026-02-01T00:00:00+01:00",
                "2026-08-01",
            ),
        )
    )


def factoring(gp):
    PRODUCTS.append(
        (
            "INSERT INTO factoring_positions (id, global_position_id, name, amount, "
            "currency, interest_rate, gross_interest_rate, last_invest_date, maturity, "
            "type, state, profitability, start, late_interest_rate) "
            "VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            (
                _product_id(),
                gp,
                "Rechnung 42",
                "1000",
                "EUR",
                "0.09",
                "0.1",
                "2026-03-01T10:00:00+01:00",
                "2026-06-01",
                "FACTORING",
                "ACTIVE",
                "0.09",
                "2026-03-01T10:00:00+01:00",
                "0.12",
            ),
        )
    )


def crowdfunding(gp):
    PRODUCTS.append(
        (
            "INSERT INTO real_estate_cf_positions (id, global_position_id, name, "
            "amount, pending_amount, currency, interest_rate, last_invest_date, "
            "maturity, type, business_type, state, extended_maturity, profitability, "
            "start, extended_interest_rate) "
            "VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            (
                _product_id(),
                gp,
                "Bauprojekt Nord",
                "2000",
                "2000",
                "EUR",
                "0.07",
                "2026-01-05T10:00:00+01:00",
                "2026-07-01",
                "LENDING",
                "DEVELOPMENT",
                "ACTIVE",
                "2026-12-31",
                "0.07",
                "2026-01-05T10:00:00+01:00",
                "0.08",
            ),
        )
    )


def loan(gp, outstanding):
    PRODUCTS.append(
        (
            "INSERT INTO loan_positions (id, global_position_id, type, currency, name, "
            "current_installment, installment_frequency, interest_type, interest_rate, "
            "loan_amount, principal_outstanding, creation, maturity, hash) "
            "VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            (
                _product_id(),
                gp,
                "MORTGAGE",
                "EUR",
                "Hypothek Wohnung",
                "900",
                "MONTHLY",
                "FIXED",
                "0.03",
                "200000",
                outstanding,
                "2026-04-01",
                "2051-04-01",
                "flat-loan",
            ),
        )
    )


ALPHA = "DE000ALPHA01"
BETA = "US000BETA001"
GAMMA = "DE000GAMMA01"
EPSILON = "DE000EPSIL01"
GROWTH = "IE000FUND001"
INCOME = "LU000FUND002"
VALUE = "IE000FUND003"


def _broker(
    when,
    alpha,
    beta,
    growth,
    income=None,
    value=None,
    *,
    gamma=True,
    deposit_open=False,
    factoring_open=False,
    epsilon=None,
):
    gp = _gp(TR, EA_BROKER, when)
    if alpha is not None:
        stock(gp, "Alpha AG", ALPHA, alpha[0], alpha[1], alpha[2])
    stock(gp, "Beta Inc", BETA, "2", beta, "280", currency="USD", kind="ETF")
    if gamma:
        stock(gp, "Gamma SE", GAMMA, "3", "330", "300")
    if epsilon is not None:
        stock(gp, "Epsilon AG", EPSILON, epsilon, "100", "90")
    fund(gp, "Growth Fund", GROWTH, growth[0], growth[1], growth[2], "Growth")
    if income is not None:
        fund(gp, "Income Fund", INCOME, income[0], income[1], income[2], "Income")
    if value is not None:
        fund(gp, "Value Fund", VALUE, value[0], value[1], value[2], "Income")
    if deposit_open:
        deposit(gp)
    if factoring_open:
        factoring(gp)
    crowdfunding(gp)
    return gp


_broker(
    "2026-01-10T18:00:00+01:00",
    ("5", "500", "450"),
    "300",
    ("10", "1000", "900"),
    ("3", "300", "290"),
    epsilon="5",
)
_broker(
    "2026-02-10T18:00:00+01:00",
    ("10", "1050", "951"),
    "310",
    ("12", "1250", "1100"),
    ("3", "305", "290"),
    deposit_open=True,
    epsilon="7",
)
_broker(
    "2026-02-21T18:00:00+01:00",
    ("10", "1040", "951"),
    "305",
    ("12", "1240", "1100"),
    None,
    ("2", "306", "306"),
    deposit_open=True,
)
_broker(
    "2026-03-10T18:00:00+01:00",
    ("6", "650", "570.6"),
    "320",
    ("12", "1270", "1100"),
    None,
    ("2", "310", "306"),
    deposit_open=True,
    factoring_open=True,
)
_broker(
    "2026-04-10T18:00:00+02:00",
    ("12", "700", "570.6"),
    "318",
    ("12", "1290", "1100"),
    None,
    ("2", "312", "306"),
    deposit_open=True,
    factoring_open=True,
)
_broker(
    "2026-05-10T18:00:00+02:00",
    None,
    "325",
    ("12", "1280", "1100"),
    None,
    ("2", "315", "306"),
    deposit_open=True,
    factoring_open=True,
)
_broker(
    "2026-08-10T18:00:00+02:00",
    None,
    "330",
    ("12", "1300", "1100"),
    None,
    ("2", "320", "306"),
)
_broker(
    "2026-11-10T18:00:00+01:00",
    None,
    "340",
    ("12", "1350", "1100"),
    None,
    ("2", "330", "306"),
)

# The account deleted in June: a fund it held stops counting then.
fund(
    _gp(TR, EA_OLD, "2026-04-01T12:00:00+02:00"),
    "Old Fund",
    "IE000OLDF001",
    "4",
    "400",
    "380",
)
# The mortgage of the flat, opened after its purchase; two snapshots on one day.
loan(_gp(TR, EA_LOAN, "2026-04-10T19:00:00+02:00"), "180000")
loan(_gp(TR, EA_LOAN, "2026-08-10T19:00:00+02:00"), "178000")
loan(_gp(TR, EA_LOAN, "2026-11-10T08:00:00+01:00"), "177100")
loan(_gp(TR, EA_LOAN, "2026-11-10T20:00:00+01:00"), "177000")


def _exchange(when, btc, eth, sol=None, matic=None, pol=None):
    gp = _gp(BIN, EA_EXCHANGE, when)
    crypto(gp, "Bitcoin", "BTC", btc[0], btc[1], btc[2])
    crypto(gp, "Ethereum", "ETH", eth[0], eth[1], eth[2])
    if sol is not None:
        crypto(gp, "Solana", "SOL", sol[0], sol[1])
    if matic is not None:
        crypto(gp, "Polygon", "MATIC", matic[0], matic[1])
    if pol is not None:
        crypto(gp, "Polygon", "POL", pol[0], pol[1])


_exchange(
    "2026-01-15T12:00:00+01:00",
    ("0.5", "20000", "15000"),
    ("2", "6000", "5000"),
    matic=("1000", "800"),
)
_exchange(
    "2026-02-15T12:00:00+01:00",
    ("0.6", "25000", "19004"),
    ("2", "6200", "5000"),
    matic=("1000", "750"),
)
_exchange(
    "2026-03-15T12:00:00+01:00",
    ("0.6", "24000", "19004"),
    ("1", "3100", "2500"),
    sol=("20", "3050"),
    matic=("1000", "700"),
)
_exchange(
    "2026-09-15T12:00:00+02:00",
    ("0.6", "30000", "19004"),
    ("1", "2900", "2500"),
    sol=("20", "2800"),
    pol=("1000", "450"),
)
_exchange(
    "2026-10-15T12:00:00+02:00",
    ("0.6", "31000", "19004"),
    ("1", "3000", "2500"),
    sol=("20", "2700"),
)

for when, btc_value, eth_value in (
    ("2026-04-01T12:00:00+02:00", "4000", "1500"),
    ("2026-10-01T12:00:00+02:00", "4500", "1700"),
):
    wallet_gp = _gp(WALLET_ENTITY, None, when)
    crypto(wallet_gp, "Bitcoin", "BTC", "0.1", btc_value, wallet=WALLET_ONE)
    crypto(wallet_gp, "Ethereum", "ETH", "0.5", eth_value, wallet=WALLET_TWO)

stock(
    _gp(DISABLED, EA_DISABLED, "2026-03-01T12:00:00+01:00"),
    "Alt AG",
    "DE000ALTAG01",
    "1",
    "50",
    "40",
)

# Manual positions: each import re-declares the vault; the last declares nothing.
IMPORTS = []
first_import = _gp(VAULT, None, "2026-03-01T12:00:00+01:00", source="MANUAL")
commodity(first_import, "Barren", "GOLD", "10", "GRAM", "600", "550")
IMPORTS.append(
    (_id("1d300000", 1), _id("1e300000", 1), first_import, "2026-03-01T12:00:00+01:00")
)
second_import = _gp(VAULT, None, "2026-09-01T12:00:00+02:00", source="MANUAL")
commodity(second_import, "Barren", "GOLD", "10", "GRAM", "700", "550")
commodity(second_import, "Münzen", "SILVER", "3", "TROY_OUNCE", "90", "80")
IMPORTS.append(
    (_id("1d300000", 2), _id("1e300000", 2), second_import, "2026-09-01T12:00:00+02:00")
)
IMPORTS.append(
    (_id("1d300000", 3), _id("1e300000", 3), None, "2026-10-20T12:00:00+02:00")
)

# --- Transactions ----------------------------------------------------------------

TRANSACTIONS = []


def _tx(number, entity, account, product, tx_type, name, amount, when, **fields):
    row = {
        "id": _id("7c300000", number),
        "ref": f"tl{number}",
        "name": name,
        "amount": amount,
        "currency": "EUR",
        "type": tx_type,
        "date": when,
        "entity_id": entity,
        "is_real": 1,
        "created_at": CREATED,
        "product_type": product,
        "fees": "0",
        "retentions": "0",
        "source": "REAL",
        "entity_account_id": account,
    }
    row.update(fields)
    TRANSACTIONS.append(row)


def _stock_tx(number, tx_type, isin, name, amount, when, **fields):
    _tx(
        number,
        TR,
        EA_BROKER,
        "STOCK_ETF",
        tx_type,
        name,
        amount,
        when,
        isin=isin,
        **fields,
    )


def _fund_tx(number, tx_type, isin, name, amount, when, **fields):
    _tx(number, TR, EA_BROKER, "FUND", tx_type, name, amount, when, isin=isin, **fields)


def _crypto_tx(number, tx_type, ticker, name, amount, when, **fields):
    _tx(
        number,
        BIN,
        EA_EXCHANGE,
        "CRYPTO",
        tx_type,
        name,
        amount,
        when,
        ticker=ticker,
        **fields,
    )


_stock_tx(1, "DIVIDEND", ALPHA, "Alpha AG", "4.5", "2026-01-05T09:00:00+01:00")
_stock_tx(
    2,
    "BUY",
    ALPHA,
    "Alpha AG",
    "500",
    "2026-02-05T10:00:00+01:00",
    shares="5",
    price="100",
    fees="1",
)
_stock_tx(
    3,
    "SELL",
    ALPHA,
    "Alpha AG",
    "440",
    "2026-03-05T10:00:00+01:00",
    shares="4",
    price="110",
    fees="1",
    retentions="2.5",
)
_stock_tx(
    4,
    "DIVIDEND",
    ALPHA,
    "Alpha AG",
    "5.5",
    "2026-03-20T09:00:00+01:00",
    net_amount="4.05",
    retentions="1.45",
)
_stock_tx(
    5, "SPLIT", ALPHA, "Alpha AG", "0", "2026-04-01T08:00:00+02:00", split_ratio="2"
)
_stock_tx(
    6,
    "SELL",
    ALPHA,
    "Alpha AG",
    "780",
    "2026-05-05T10:00:00+02:00",
    shares="12",
    price="65",
    fees="1",
)
_stock_tx(7, "FEE", ALPHA, "Alpha AG", "2", "2026-06-01T09:00:00+02:00")
# bought before its first snapshot: Python replays it with instrument prices
_stock_tx(
    8,
    "BUY",
    GAMMA,
    "Gamma SE",
    "300",
    "2026-01-02T10:00:00+01:00",
    shares="3",
    price="100",
)
_fund_tx(
    10,
    "BUY",
    GROWTH,
    "Growth Fund",
    "200",
    "2026-02-03T10:00:00+01:00",
    shares="2",
    price="100",
)
_fund_tx(
    11,
    "SWITCH_FROM",
    INCOME,
    "Income Fund",
    "306",
    "2026-02-20T10:00:00+01:00",
    shares="3",
    portfolio_name="Income",
)
_fund_tx(
    12,
    "SWITCH_TO",
    VALUE,
    "Value Fund",
    "306",
    "2026-02-21T10:00:00+01:00",
    shares="2",
    portfolio_name="Income",
)
_crypto_tx(
    20, "BUY", "MATIC", "Polygon", "800", "2026-01-02T10:00:00+01:00", shares="1000"
)
_crypto_tx(
    21,
    "BUY",
    "BTC",
    "Bitcoin",
    "4000",
    "2026-02-01T10:00:00+01:00",
    shares="0.1",
    price="40000",
    fees="4",
)
_crypto_tx(
    22, "SWAP_FROM", "ETH", "Ethereum", "3000", "2026-03-01T10:00:00+01:00", shares="1"
)
_crypto_tx(
    23, "SWAP_TO", "SOL", "Solana", "2990", "2026-03-01T10:05:00+01:00", shares="20"
)
_crypto_tx(
    24, "SELL", "POL", "Polygon", "500", "2026-10-01T10:00:00+02:00", shares="1000"
)
_tx(
    30,
    TR,
    EA_BROKER,
    "DEPOSIT",
    "INVESTMENT",
    "Festgeld 6M",
    "5000",
    "2026-02-01T09:00:00+01:00",
)
_tx(
    31,
    TR,
    EA_BROKER,
    "DEPOSIT",
    "REPAYMENT",
    "Festgeld 6M",
    "5000",
    "2026-08-01T09:00:00+02:00",
)
_tx(
    32,
    TR,
    EA_BROKER,
    "DEPOSIT",
    "INTEREST",
    "Festgeld 6M",
    "75",
    "2026-08-01T09:00:00+02:00",
    net_amount="60",
    retentions="15",
)
_tx(
    40,
    TR,
    EA_BROKER,
    "FACTORING",
    "INVESTMENT",
    "Rechnung 42",
    "1000",
    "2026-03-01T10:00:00+01:00",
)
# the same leg reported twice
_tx(
    41,
    TR,
    EA_BROKER,
    "FACTORING",
    "INVESTMENT",
    "Rechnung 42",
    "1000",
    "2026-03-01T10:00:00+01:00",
    ref="tl41-copy",
)
_tx(
    42,
    TR,
    EA_BROKER,
    "REAL_ESTATE_CF",
    "INVESTMENT",
    "Bauprojekt Nord",
    "2000",
    "2026-01-05T10:00:00+01:00",
)
_tx(
    43,
    TR,
    EA_BROKER,
    "REAL_ESTATE_CF",
    "INTEREST",
    "Bauprojekt Nord",
    "35",
    "2026-07-01T10:00:00+02:00",
    net_amount="28.35",
    retentions="6.65",
)

HISTORIC = [
    {
        "id": _id("7d300000", 1),
        "name": "Rechnung 42",
        "invested": "1000",
        "repaid": "1000",
        "returned": "1030",
        "currency": "EUR",
        "last_invest_date": "2026-03-01T10:00:00+01:00",
        "last_tx_date": "2026-03-01T10:00:00+01:00",
        "effective_maturity": "2026-06-01",
        "net_return": "30",
        "fees": "1.5",
        "retentions": "5.7",
        "interests": "30",
        "state": "COMPLETED",
        "entity_id": TR,
        "product_type": "FACTORING",
        "created_at": CREATED,
        "entity_account_id": EA_BROKER,
        "source": "REAL",
    },
]

# --- Net worth points and the flat -----------------------------------------------

POINTS = [
    (
        "2026-01-31",
        "EUR",
        "50000.00",
        '{"ACCOUNT": "30000.00", "STOCK_ETF": "20000.00"}',
    ),
    (
        "2026-04-30",
        "EUR",
        "-127000.50",
        '{"ACCOUNT": "31000.50", "STOCK_ETF": "21000.00", "LOAN": "-180000.00", "CRYPTO": 1000}',
    ),
    ("2026-09-30", "EUR", "60000", '{"ACCOUNT": "35000", "STOCK_ETF": "25000"}'),
    ("2026-11-17", "EUR", "61000.25", '{"ACCOUNT": "36000.25", "STOCK_ETF": "25000"}'),
    ("2026-11-18", "EUR", "99999", '{"ACCOUNT": "99999"}'),
]

REAL_ESTATE = (
    RE_FLAT,
    "Wohnung Leipzig",
    "EUR",
    None,
    False,
    True,
    1,
    2,
    None,
    None,
    "2025-06-01",
    "250000",
    "[]",
    "260000",
    None,
    '[{"date": "2026-09-01", "amount": "262000", "notes": null, "market_value": true}, '
    '{"date": "2026-03-01", "amount": "255000", "notes": null, "market_value": true}, '
    '{"date": "2026-05-01", "amount": "999999", "notes": null, "market_value": false}]',
    None,
    "2026-01-05 10:00:00+01:00",
    None,
)
FLAT_FLOWS = [
    (
        _id("1f300000", 1),
        "LOAN",
        "Hypothek",
        "{}",
        "flat-loan",
        "Hypothek",
        "900",
        "EXPENSE",
    ),
    (
        _id("1f300000", 2),
        "LOAN",
        "Privatkredit",
        '{"type": "STANDARD", "loan_amount": "20000", "interest_rate": "0.05", '
        '"euribor_rate": null, "interest_type": "FIXED", "fixed_years": null, '
        '"fixed_interest_rate": null, "principal_outstanding": "15000.5", '
        '"monthly_interests": null}',
        None,
        "Privatkredit",
        "300",
        "EXPENSE",
    ),
    (_id("1f300000", 3), "RENT", "Miete", "{}", None, "Miete", "800", "EARNING"),
]


def _insert(table, row):
    columns = ", ".join(row)
    placeholders = ", ".join("?" for _ in row)
    return f"INSERT INTO {table} ({columns}) VALUES ({placeholders})", tuple(
        row.values()
    )


async def fill(client):
    async with client.tx() as cursor:
        for row in ENTITIES:
            await cursor.execute(
                "INSERT INTO entities (id, name, natural_id, type, origin, icon_url) "
                "VALUES (?, ?, ?, ?, ?, ?)",
                row,
            )
        for row in ACCOUNTS:
            await cursor.execute(
                "INSERT INTO entity_accounts (id, name, entity_id, created_at, "
                "deleted_at) VALUES (?, ?, ?, ?, ?)",
                row,
            )
        for row in WALLETS:
            await cursor.execute(
                "INSERT INTO crypto_wallets (id, entity_id, name, address_source, "
                "created_at, include_wallet_tokens) VALUES (?, ?, ?, ?, ?, ?)",
                row,
            )
        for row in GLOBAL_POSITIONS:
            await cursor.execute(
                "INSERT INTO global_positions (id, entity_id, date, source, "
                "entity_account_id) VALUES (?, ?, ?, ?, ?)",
                row,
            )
        for sql, values in PRODUCTS:
            await cursor.execute(sql, values)
        for row_id, import_id, gp, when in IMPORTS:
            await cursor.execute(
                "INSERT INTO virtual_data_imports (id, import_id, global_position_id, "
                "source, date, feature, entity_id) VALUES (?, ?, ?, ?, ?, ?, ?)",
                (row_id, import_id, gp, "MANUAL", when, "POSITION", VAULT),
            )
        for row in TRANSACTIONS:
            await cursor.execute(*_insert("investment_transactions", row))
        for row in HISTORIC:
            await cursor.execute(*_insert("investment_historic", row))
        for row in POINTS:
            await cursor.execute(
                "INSERT INTO networth_timeline_points (date, currency, total, breakdown) "
                "VALUES (?, ?, ?, ?)",
                row,
            )
        await cursor.execute(
            "INSERT INTO networth_timeline_meta (id, inputs_signature, "
            "last_computed_date) VALUES (1, ?, ?)",
            ("fixture", "2026-11-18"),
        )
        await cursor.execute(household.INSERT_REAL_ESTATE, REAL_ESTATE)
        for (
            flow_id,
            subtype,
            description,
            payload,
            link,
            name,
            amount,
            kind,
        ) in FLAT_FLOWS:
            await cursor.execute(
                "INSERT INTO periodic_flows (id, name, amount, currency, flow_type, "
                "frequency, enabled, since) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                (flow_id, name, amount, "EUR", kind, "MONTHLY", 1, "2025-07-01"),
            )
            await cursor.execute(
                household.INSERT_REAL_ESTATE_FLOW,
                (RE_FLAT, flow_id, subtype, description, payload, link),
            )


TABLES = {
    "entities": (),
    "entity_accounts": (),
    "crypto_wallets": (),
    "global_positions": (),
    "stock_positions": (),
    "fund_portfolios": (),
    "fund_positions": (),
    "crypto_currency_positions": (),
    "crypto_currency_initial_investments": (),
    "commodity_positions": (),
    "deposit_positions": (),
    "factoring_positions": (),
    "real_estate_cf_positions": (),
    "loan_positions": (),
    "virtual_data_imports": (),
    "investment_transactions": (),
    "investment_historic": (),
    "networth_timeline_points": (),
    "networth_timeline_meta": (),
    "real_estate": (),
    "real_estate_flows": (),
    "periodic_flows": (),
}

TIMELINES = Scenario("timelines", fill, TABLES)


# --- The slices ----------------------------------------------------------------


class FixedDateTime(datetime):
    @classmethod
    def now(cls, tz=None):
        return datetime(TODAY.year, TODAY.month, TODAY.day, 12, tzinfo=tz)


def register_networth(app, client):
    rates = WarmRates()

    @app.route(NETWORTH_PATH, methods=["GET"])
    async def networth_route():
        # A new use case per request: Python's caches would carry a series from
        # one fixture database into another.
        use_case = GetNetworthTimelineImpl(
            NetworthTimelineSQLRepository(client),
            rates,
            EntitySQLRepository(client),
            RealEstateRepository(client),
            upstream.historic_metal_client(None),
        )
        original = networth_module.datetime
        networth_module.datetime = FixedDateTime
        try:
            return await networth_timeline(use_case)
        finally:
            networth_module.datetime = original


GAINS_ROUTES = instrument_history.routes(upstream.COMMON)
GAINS_METALS_ROUTES = instrument_history.routes({**upstream.COMMON, **upstream.METALS})


def _register_gains(metals):
    def register(app, client):
        routes = GAINS_METALS_ROUTES if metals else GAINS_ROUTES
        rates = WarmRates(routes, synthesize=instrument_history.synthesize)
        historic_base = rates.server.url if metals else None
        # One adapter for the slice, as for the life of the server, so that its
        # caches carry over from request to request.
        instruments = yi.instrument_provider(rates.server.url)
        started = []

        @app.route(GAINS_PATH, methods=["GET"])
        async def gains_route():
            if not started:
                await yi.clear_caches()
                started.append(True)
            return await _gains(client, rates, historic_base, instruments)

    return register


async def _gains(client, rates, historic_base, instruments):
    # A new use case and historic client per request, as before: Python's caches
    # of computed timelines would carry a timeline from one fixture database into
    # another. The instrument prices and splits are cached in the database.
    use_case = GetGainsTimelineImpl(
        GainsTimelineSQLRepository(client),
        rates,
        EntitySQLRepository(client),
        upstream.historic_metal_client(historic_base),
        instruments,
        InstrumentPriceHistorySQLRepository(client),
    )
    original = gains_module.datetime
    gains_module.datetime = FixedDateTime
    try:
        return await gains_timeline(use_case)
    finally:
        gains_module.datetime = original


def _sessions(path, query):
    return [
        case(
            "no session while unlocked",
            "timelines",
            path,
            query=query,
            session="none",
            compare="forwarded",
        ),
        case(
            "unknown session while unlocked",
            "timelines",
            path,
            query=query,
            session="unknown",
            compare="forwarded",
        ),
        case(
            "no session while locked",
            "timelines",
            path,
            query=query,
            session="none",
            unlocked=False,
            compare="forwarded",
        ),
        case(
            "unknown session while locked",
            "timelines",
            path,
            query=query,
            session="unknown",
            unlocked=False,
            compare="forwarded",
        ),
    ]


def networth_cases():
    def get(name, database, query, **options):
        return case(name, database, NETWORTH_PATH, query=query, **options)

    def passed_on(name, database, query):
        return get(name, database, query, compare="forwarded", passed_on=True)

    fast = "no_calculation=true"
    entries = [
        get("no currency", "timelines", fast),
        get("an empty currency", "timelines", f"base_currency=&{fast}"),
        get(
            "an invalid from_date",
            "timelines",
            f"base_currency=EUR&{fast}&from_date=2026-02-30",
        ),
        get("an invalid to_date", "timelines", f"base_currency=EUR&{fast}&to_date=x"),
        get(
            "a reversed range",
            "timelines",
            f"base_currency=EUR&{fast}&from_date=2026-05-01&to_date=2026-04-01",
        ),
        get(
            "a reversed range without no_calculation",
            "timelines",
            "base_currency=EUR&from_date=2026-05-01&to_date=2026-04-01",
        ),
        get("nothing stored", "empty", f"base_currency=EUR&{fast}"),
        get("stored points and the flat", "timelines", f"base_currency=EUR&{fast}"),
        get(
            "from a date", "timelines", f"base_currency=EUR&{fast}&from_date=2026-04-15"
        ),
        get(
            "up to a date", "timelines", f"base_currency=EUR&{fast}&to_date=2026-08-31"
        ),
        get(
            "up to a date before the mortgage",
            "timelines",
            f"base_currency=EUR&{fast}&to_date=2026-03-31",
        ),
        get(
            "a range of one day",
            "timelines",
            f"base_currency=EUR&{fast}&from_date=2026-04-30&to_date=2026-04-30",
        ),
        get(
            "a range without data",
            "timelines",
            f"base_currency=EUR&{fast}&from_date=2020-01-01&to_date=2020-12-31",
        ),
        get(
            "dates in other ISO forms",
            "timelines",
            f"base_currency=EUR&{fast}&from_date=20260301&to_date=2026-W40-1",
        ),
        get(
            "empty dates are no dates",
            "timelines",
            f"base_currency=EUR&{fast}&from_date=&to_date=",
        ),
        get(
            "no_calculation spelled 1",
            "timelines",
            "base_currency=EUR&no_calculation=1",
        ),
        get(
            "no_calculation spelled YES",
            "timelines",
            "base_currency=EUR&no_calculation=YES",
        ),
        get("the currency in lower case", "household", f"base_currency=eur&{fast}"),
        get(
            "properties with linked mortgages", "household", f"base_currency=EUR&{fast}"
        ),
        get(
            "properties from a date",
            "household",
            f"base_currency=EUR&{fast}&from_date=2026-06-01",
        ),
        get("no property", "portfolio", f"base_currency=EUR&{fast}"),
        get("unusual positions", "portfolio_invalid", f"base_currency=EUR&{fast}"),
        get("properties in another currency", "household", f"base_currency=USD&{fast}"),
        passed_on(
            "a currency beyond ASCII", "household", f"base_currency=%C3%A9ur&{fast}"
        ),
        passed_on(
            "an unreadable property", "household_invalid", f"base_currency=EUR&{fast}"
        ),
        *_sessions(NETWORTH_PATH, f"base_currency=EUR&{fast}"),
    ]
    # The requests that compute and store points are recorded as writes
    # (db_routes/position_writes.py, slice P8c).
    return entries


def gains_cases():
    def get(name, database, query, **options):
        return case(name, database, GAINS_PATH, query=query, **options)

    def passed_on(name, database, query):
        return get(name, database, query, compare="forwarded", passed_on=True)

    tr = f"entity={TR}"
    half = "&to_date=2026-06-30"
    alpha = f"base_currency=EUR&asset=STOCK_ETF:{ALPHA}"
    return [
        get("no currency", "timelines", "product_type=CRYPTO"),
        get("no product type or asset", "timelines", "base_currency=EUR"),
        get(
            "an unknown product type",
            "timelines",
            "base_currency=EUR&product_type=SHARES",
        ),
        get("an asset without a key", "timelines", "base_currency=EUR&asset=FUND:"),
        get(
            "an asset without a product type", "timelines", "base_currency=EUR&asset=:X"
        ),
        get("an asset without a colon", "timelines", "base_currency=EUR&asset=FUND"),
        get(
            "an asset of an unknown product type",
            "timelines",
            "base_currency=EUR&asset=SHARES:X",
        ),
        get(
            "a portfolio without funds",
            "timelines",
            "base_currency=EUR&product_type=CRYPTO&portfolio=Growth",
        ),
        get(
            "an empty portfolio is ignored",
            "timelines",
            f"base_currency=EUR&product_type=CRYPTO&portfolio={half}",
        ),
        get(
            "an unknown equity type",
            "timelines",
            "base_currency=EUR&product_type=STOCK_ETF&equity_type=bond",
        ),
        get(
            "an equity type without stocks",
            "timelines",
            "base_currency=EUR&product_type=FUND&equity_type=ETF",
        ),
        get(
            "an invalid wallet",
            "timelines",
            "base_currency=EUR&product_type=CRYPTO&wallet_id=x",
        ),
        get(
            "a wallet without crypto",
            "timelines",
            f"base_currency=EUR&product_type=FUND&wallet_id={WALLET_ONE}",
        ),
        get(
            "an invalid entity",
            "timelines",
            "base_currency=EUR&product_type=CRYPTO&entity=x",
        ),
        get(
            "an invalid date",
            "timelines",
            "base_currency=EUR&product_type=CRYPTO&from_date=2026-13-01",
        ),
        get(
            "a reversed range",
            "timelines",
            "base_currency=EUR&product_type=CRYPTO&from_date=2026-05-01&to_date=2026-04-01",
        ),
        get(
            "an unknown accrual",
            "timelines",
            "base_currency=EUR&product_type=DEPOSIT&accrue_fixed_income=daily",
        ),
        get(
            "an unknown mode",
            "timelines",
            "base_currency=EUR&product_type=CRYPTO&calculation_mode=fast",
        ),
        passed_on(
            "a product type without gains",
            "timelines",
            "base_currency=EUR&product_type=ACCOUNT",
        ),
        passed_on(
            "an equity type beyond ASCII",
            "timelines",
            "base_currency=EUR&product_type=STOCK_ETF&equity_type=%C3%A9tf",
        ),
        get(
            "nothing stored",
            "empty",
            "base_currency=EUR&product_type=STOCK_ETF&product_type=CRYPTO",
        ),
        get(
            "nothing stored, snapshots",
            "empty",
            "base_currency=EUR&product_type=FUND&calculation_mode=snapshots",
        ),
        get("buys, sells and a split", "timelines", alpha),
        get(
            "a stock replayed from a date",
            "timelines",
            f"{alpha}&from_date=2026-03-01&to_date=2026-03-31",
        ),
        get(
            "a stock replayed in a range",
            "timelines",
            f"{alpha}&from_date=2026-02-07&to_date=2026-04-15",
        ),
        # the snapshots before the range are not loaded, so the splits are asked for
        get(
            "a stock after its last sale",
            "timelines",
            f"{alpha}&from_date=2026-05-20{half}",
        ),
        get("a stock up to a date", "timelines", f"{alpha}&to_date=2026-04-15"),
        get(
            "a stock by its equity type",
            "timelines",
            f"{alpha}&equity_type=STOCK{half}",
        ),
        get(
            "a stock in its own currency",
            "timelines",
            f"base_currency=USD&asset=STOCK_ETF:{BETA}{half}",
        ),
        get(
            "stocks in two currencies",
            "timelines",
            "base_currency=EUR&product_type=STOCK_ETF&to_date=2026-03-31",
        ),
        get(
            "a stock bought before its first snapshot",
            "timelines",
            f"base_currency=EUR&asset=STOCK_ETF:{GAMMA}&to_date=2026-03-31",
        ),
        get(
            "a share count no transaction explains",
            "timelines",
            f"base_currency=EUR&asset=STOCK_ETF:{EPSILON}&to_date=2026-03-31",
        ),
        get("funds with a switch", "timelines", "base_currency=EUR&product_type=FUND"),
        get(
            "funds replayed from a date",
            "timelines",
            "base_currency=EUR&product_type=FUND&from_date=2026-02-15&to_date=2026-03-31",
        ),
        get(
            "funds from a later date",
            "timelines",
            "base_currency=EUR&product_type=FUND&from_date=2026-06-01",
        ),
        get(
            "funds of a portfolio",
            "timelines",
            f"base_currency=EUR&product_type=FUND&portfolio=Income{half}",
        ),
        get(
            "funds of an entity",
            "timelines",
            f"base_currency=EUR&product_type=FUND&{tr}{half}",
        ),
        get(
            "funds as snapshots",
            "timelines",
            f"base_currency=EUR&product_type=FUND&calculation_mode=SNAPSHOTS{half}",
        ),
        get(
            "crypto with a swap and a new symbol",
            "timelines",
            "base_currency=EUR&product_type=CRYPTO",
        ),
        get(
            "crypto from a date",
            "timelines",
            f"base_currency=EUR&product_type=CRYPTO&from_date=2026-03-01{half}",
        ),
        get(
            "crypto up to a date",
            "timelines",
            "base_currency=EUR&product_type=CRYPTO&to_date=2026-03-31",
        ),
        get(
            "crypto of one wallet",
            "timelines",
            f"base_currency=EUR&product_type=CRYPTO&wallet_id={WALLET_ONE}",
        ),
        get(
            "crypto of two wallets",
            "timelines",
            f"base_currency=EUR&product_type=CRYPTO&wallet_id={WALLET_TWO}&wallet_id={WALLET_ONE.upper()}",
        ),
        get(
            "crypto as snapshots",
            "timelines",
            f"base_currency=EUR&product_type=CRYPTO&calculation_mode=snapshots{half}",
        ),
        get("one coin", "timelines", f"base_currency=EUR&asset=CRYPTO:BTC{half}"),
        get("a deposit", "timelines", "base_currency=EUR&product_type=DEPOSIT"),
        get(
            "a deposit accruing net",
            "timelines",
            "base_currency=EUR&product_type=DEPOSIT&accrue_fixed_income=net&to_date=2026-08-31",
        ),
        get(
            "a deposit accruing gross",
            "timelines",
            "base_currency=EUR&product_type=DEPOSIT&accrue_fixed_income=GROSS&to_date=2026-08-31",
        ),
        get(
            "a settled factoring investment",
            "timelines",
            f"base_currency=EUR&product_type=FACTORING{half}",
        ),
        get(
            "a factoring investment from a date",
            "timelines",
            f"base_currency=EUR&product_type=FACTORING&from_date=2026-04-01&accrue_fixed_income=NET{half}",
        ),
        get(
            "crowdfunding accruing",
            "timelines",
            f"base_currency=EUR&product_type=REAL_ESTATE_CF&accrue_fixed_income=NET{half}",
        ),
        get(
            "fixed income together",
            "timelines",
            "base_currency=EUR&product_type=DEPOSIT&product_type=FACTORING&product_type=REAL_ESTATE_CF&accrue_fixed_income=GROSS&to_date=2026-08-31",
        ),
        get(
            "manual commodities",
            "timelines",
            "base_currency=EUR&product_type=COMMODITY",
        ),
        get(
            "gold by type",
            "timelines",
            "base_currency=EUR&asset=COMMODITY:GOLD&from_date=2026-08-01",
        ),
        get(
            "commodities as snapshots",
            "timelines",
            "base_currency=EUR&product_type=COMMODITY&calculation_mode=SNAPSHOTS&from_date=2026-08-01",
        ),
        get(
            "everything Rust can answer",
            "timelines",
            "base_currency=EUR&product_type=CRYPTO&product_type=COMMODITY&product_type=DEPOSIT&product_type=FUND&to_date=2026-06-30&asset=STOCK_ETF:"
            + ALPHA,
        ),
        get(
            "a disabled entity",
            "timelines",
            f"base_currency=EUR&product_type=STOCK_ETF&entity={DISABLED}",
        ),
        get(
            "an entity with nothing",
            "timelines",
            f"base_currency=EUR&product_type=CRYPTO&entity={WALLET_ENTITY}&entity={VAULT}{half}",
        ),
        get(
            "the currency spelled otherwise",
            "timelines",
            "base_currency=eur&product_type=CRYPTO&to_date=2026-03-31",
        ),
        get(
            "household crypto in a currency spelled otherwise",
            "household",
            "base_currency=EUR&product_type=CRYPTO",
        ),
        get(
            "household funds bought before any snapshot",
            "household",
            "base_currency=EUR&product_type=FUND",
        ),
        get(
            "household stocks",
            "household",
            "base_currency=EUR&product_type=STOCK_ETF&to_date=2026-03-31",
        ),
        get(
            "portfolio fixed income",
            "portfolio",
            "base_currency=EUR&product_type=DEPOSIT&product_type=FACTORING&product_type=REAL_ESTATE_CF&accrue_fixed_income=NET&from_date=2026-06-01",
        ),
        get(
            "portfolio commodities in two currencies",
            "portfolio",
            "base_currency=EUR&product_type=COMMODITY",
        ),
        get("portfolio gold", "portfolio", "base_currency=EUR&asset=COMMODITY:GOLD"),
        get(
            "portfolio crypto",
            "portfolio",
            "base_currency=EUR&product_type=CRYPTO&calculation_mode=SNAPSHOTS",
        ),
        *[
            passed_on(
                f"unusual stored values: {product_type}, {mode.lower()}",
                "portfolio_invalid",
                f"base_currency=EUR&product_type={product_type}&calculation_mode={mode}",
            )
            for product_type in (
                "STOCK_ETF",
                "FUND",
                "CRYPTO",
                "COMMODITY",
                "DEPOSIT",
                "FACTORING",
                "REAL_ESTATE_CF",
            )
            for mode in ("HYBRID", "SNAPSHOTS")
        ],
        *_sessions(GAINS_PATH, "base_currency=EUR&product_type=CRYPTO"),
    ]


def gains_metal_cases():
    """The commodities, revalued with historic prices before the cut-off."""

    def get(name, database, query):
        return case(name, database, GAINS_PATH, query=query)

    return [
        get(
            "manual commodities",
            "timelines",
            "base_currency=EUR&product_type=COMMODITY",
        ),
        get(
            "manual commodities in dollars",
            "timelines",
            "base_currency=USD&product_type=COMMODITY",
        ),
        get("gold by type", "timelines", "base_currency=EUR&asset=COMMODITY:GOLD"),
        get(
            "commodities as snapshots",
            "timelines",
            "base_currency=EUR&product_type=COMMODITY&calculation_mode=SNAPSHOTS",
        ),
        get(
            "commodities up to a date",
            "timelines",
            "base_currency=EUR&product_type=COMMODITY&to_date=2026-05-31",
        ),
        get("portfolio gold", "portfolio", "base_currency=EUR&asset=COMMODITY:GOLD"),
        get(
            "portfolio commodities in two currencies",
            "portfolio",
            "base_currency=EUR&product_type=COMMODITY",
        ),
    ]


NETWORTH_SLICE = Slice(
    "networth_timeline",
    (
        EMPTY,
        TIMELINES,
        household.HOUSEHOLD,
        household.HOUSEHOLD_INVALID,
        portfolio.PORTFOLIO,
        portfolio.PORTFOLIO_INVALID,
    ),
    register_networth,
    networth_cases,
    context={"today": TODAY.isoformat(), **warm_context()},
)
GAINS_SLICE = Slice(
    "gains_timeline",
    (
        EMPTY,
        TIMELINES,
        household.HOUSEHOLD,
        portfolio.PORTFOLIO,
        portfolio.PORTFOLIO_INVALID,
    ),
    _register_gains(False),
    gains_cases,
    # The routes grow with the answers written for the instrument requests.
    context={"today": TODAY.isoformat(), "rates": "warm_up", "upstream": GAINS_ROUTES},
)
GAINS_METALS_SLICE = Slice(
    "gains_timeline_metals",
    (TIMELINES, portfolio.PORTFOLIO),
    _register_gains(True),
    gains_metal_cases,
    context={
        "today": TODAY.isoformat(),
        "metal_history": True,
        "rates": "warm_up",
        "upstream": GAINS_METALS_ROUTES,
    },
)
