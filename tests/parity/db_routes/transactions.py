# SPDX-License-Identifier: AGPL-3.0-only
"""The transactions: GET /api/v1/transactions.

The portfolio database (portfolio.py, ledger.py) holds account transactions and
transactions of every investment product the repository writes, with labels and
transfer pairs. The cases read pages of them with every query parameter the
route reads, in the spellings it accepts and those it rejects: `page` and
`limit` as `int()` reads them, entities, product and transaction types and dates
as pydantic reads them, the historic entry and the labels as `uuid.UUID` reads
them, the unlabeled flag and the search. The route ignores `sort_by` and
`sort_order`. The invalid database holds one transaction per entity with one value
Python reads differently or fails on, so that a query for one entity shows how
Python answers that value.

`functions` records how pydantic reads the dates of the query and the GLOB and
LIKE patterns of the search, for inputs no database row could show.
"""

from db_routes import ledger, portfolio
from db_routes.harness import EMPTY, Slice, case

from application.use_cases.get_transactions import GetTransactionsImpl
from domain.transactions import TransactionQueryRequest
from infrastructure.controller.routes.transactions import transactions
from infrastructure.repository.entity.entity_repository import EntitySQLRepository
from infrastructure.repository.transaction.transaction_repository import (
    TransactionSQLRepository,
    _glob_pattern,
    _like_pattern,
)

PATH = "/api/v1/transactions"


def register(app, client):
    use_case = GetTransactionsImpl(
        TransactionSQLRepository(client), EntitySQLRepository(client)
    )

    @app.route(PATH, methods=["GET"])
    async def transactions_route():
        return await transactions(use_case)


TR = str(portfolio.TR)
BIN = str(portfolio.BIN)
MANUAL_BANK = str(portfolio.MANUAL_BANK)
EXT_NEVER = str(portfolio.EXT_NEVER)
ENTRY = str(ledger.entry_id(1))
FOOD = str(ledger.LABEL_FOOD)
SALARY = str(ledger.LABEL_SALARY)
UNUSED = str(ledger.LABEL_UNUSED)
EVERY = "limit=100"


def cases():
    def get(name, database="portfolio", **options):
        return case(name, database, PATH, **options)

    def query(name, text, **options):
        return get(name, query=text, **options)

    def passed_on(name, text, database="portfolio"):
        return get(name, database, query=text, compare="forwarded", passed_on=True)

    entries = [
        get("no transactions", "empty"),
        get("the first page"),
        query("every transaction", EVERY),
        # Paging as `int()` reads it and SQLite's LIMIT and OFFSET apply it.
        query("the second page of five", "page=2&limit=5"),
        query("the third page of five", "page=3&limit=5"),
        query("a page beyond the last", "page=10&limit=5"),
        query("page zero", "page=0&limit=5"),
        query("a negative page", "page=-1&limit=5"),
        query("a limit of zero", "limit=0"),
        query("a negative limit is no limit", "limit=-1"),
        query("a limit with a sign and spaces", "limit=+%203%20&page=%202"),
        query("a limit with an underscore", "limit=1_2"),
        query("a page in Arabic-Indic digits", "page=%D9%A2&limit=4"),
        query("the first of repeated values", "limit=2&limit=50"),
        passed_on("a page int() rejects", "page=abc"),
        passed_on("an empty page", "page="),
        passed_on("a limit with a fraction", "limit=1.5"),
        passed_on("a page beyond 64 bits", "page=99999999999999999999"),
        passed_on("an offset beyond 64 bits", "page=4611686018427387905&limit=4"),
        # The route ignores the sort parameters.
        query(
            "sort parameters are ignored",
            "sort_by=amount&sort_order=asc&limit=20",
        ),
        query("an unknown sort is ignored too", "sort_by=name&sort_order=up"),
        # Entities, read by pydantic.
        query("one entity", f"entity={TR}&{EVERY}"),
        query("two entities", f"entity={BIN}&entity={MANUAL_BANK}&{EVERY}"),
        query("an entity id in upper case", f"entity={TR.upper()}&{EVERY}"),
        query("an entity id in braces", f"entity=%7B{TR}%7D&{EVERY}"),
        query("an entity id as a URN", f"entity=urn:uuid:{TR}"),
        query("an entity id without hyphens", f"entity={TR.replace('-', '')}"),
        query(
            "a disabled entity: only its manual transactions",
            f"entity={EXT_NEVER}&{EVERY}",
        ),
        query("an unknown entity", "entity=00000000-0000-4000-8000-000000000000"),
        passed_on("an entity id pydantic rejects", "entity=not-a-uuid"),
        passed_on("an entity id with a sign", f"entity=%2B{TR}"),
        passed_on("an entity id as an upper-case URN", f"entity=URN:UUID:{TR}"),
        passed_on("an empty entity id", "entity="),
        # Product and transaction types, read by pydantic.
    ]
    for product in (
        "ACCOUNT",
        "STOCK_ETF",
        "CRYPTO",
        "FUND",
        "FUND_PORTFOLIO",
        "FACTORING",
        "REAL_ESTATE_CF",
        "DEPOSIT",
        "LOAN",
    ):
        entries.append(query(f"product type {product}", f"product_type={product}"))
    entries += [
        query(
            "two product types",
            f"product_type=CRYPTO&product_type=FUND&{EVERY}",
        ),
        passed_on("a product type in lower case", "product_type=stock_etf"),
        passed_on("an empty product type", "product_type="),
        query("inflows", "type=INFLOW"),
        query("buys and sells", f"type=BUY&type=SELL&{EVERY}"),
        passed_on("a transaction type in lower case", "type=buy"),
        # Dates, read by pydantic; a `to_date` of ten characters is extended to
        # the end of its day.
        query("from a day", f"from_date=2026-03-04&{EVERY}"),
        query(
            "to a day, which ends at its last microsecond",
            f"to_date=2026-03-03&{EVERY}",
        ),
        query("from and to the same day", "from_date=2026-03-06&to_date=2026-03-06"),
        query("from a time", f"from_date=2026-03-04T09:00&{EVERY}"),
        query(
            "from a time with an offset",
            f"from_date=2026-03-04T09:00:00%2B01:00&{EVERY}",
        ),
        query("to a time in UTC", f"to_date=2026-03-02T15:00:00Z&{EVERY}"),
        query("to a time with a fraction", f"to_date=2026-03-02T12:30:00.25&{EVERY}"),
        query("to a time with a comma", f"to_date=2026-03-02T12:30:00,250001&{EVERY}"),
        query("from a time with a space", f"from_date=2026-03-08+23:00:00&{EVERY}"),
        query(
            "from a time with a compact offset", "from_date=2026-03-08T23:00:00-0130"
        ),
        query("to the last day", f"to_date=9999-12-31&{EVERY}"),
        query("from the first day", "from_date=0001-01-01&limit=3"),
        passed_on("a date as seconds since 1970", "from_date=1772323200"),
        passed_on("a compact date", "from_date=20260301"),
        passed_on("an empty from date", "from_date="),
        passed_on("an empty to date", "to_date="),
        passed_on("a day that does not exist", "to_date=2026-02-30"),
        passed_on("ten characters that are not a date", "to_date=1772323200"),
        passed_on(
            "a time with seven fraction digits", "from_date=2026-03-04T09:00:00.1234567"
        ),
        passed_on("an offset in hours", "from_date=2026-03-04T09:00:00%2B01"),
        # The historic entry, read by uuid.UUID.
        query("the transactions of a historic entry", f"historic_entry_id={ENTRY}"),
        query("a historic entry in upper case", f"historic_entry_id={ENTRY.upper()}"),
        query("a historic entry in braces", f"historic_entry_id=%7B{ENTRY}%7D"),
        query(
            "a historic entry with spaces, which uuid.UUID strips",
            f"historic_entry_id=+{ENTRY}+",
        ),
        query(
            "an unknown historic entry",
            "historic_entry_id=00000000-0000-4000-8000-000000000000",
        ),
        query("an invalid historic entry", "historic_entry_id=x"),
        query(
            "an invalid historic entry and label",
            "historic_entry_id=x&label=y",
        ),
        passed_on("an empty historic entry", "historic_entry_id="),
        passed_on(
            "an invalid page before an invalid historic entry",
            "page=x&historic_entry_id=y",
        ),
        # Labels, read by uuid.UUID.
        query("one label", f"label={FOOD}"),
        query("either of two labels", f"label={FOOD}&label={SALARY}"),
        query("a label in upper case", f"label={SALARY.upper()}"),
        query("a label no transaction has", f"label={UNUSED}"),
        query("without a label", f"exclude_label={FOOD}&{EVERY}"),
        query(
            "with one label and without another",
            f"label={SALARY}&exclude_label={FOOD}",
        ),
        query("an invalid label", "label=x"),
        query("an invalid excluded label", f"label={FOOD}&exclude_label=x"),
        query("an empty label", "label="),
        query("an invalid label and entity", "label=x&entity=y"),
        # Unlabeled account transactions that are no cash leg.
        query("unlabeled", f"unlabeled=true&{EVERY}"),
        query("unlabeled in upper case", f"unlabeled=TRUE&{EVERY}"),
        query("a flag other than true", "unlabeled=yes"),
        # The search: GLOB over names and counterparties with the accents and
        # cases Python counts as the same letter, LIKE over the ISINs of stocks
        # and funds.
        query("a search without accents", "search=cafe"),
        query("a search in upper case with an accent", "search=CAF%C3%89"),
        query("a search for a counterparty", "search=m%C3%BCller"),
        query("a search for ß", "search=stra%C3%9Fe"),
        query("a search for ss", f"search=strasse&{EVERY}"),
        query("a search for accented capitals", "search=elan+nandu"),
        query("a search for a question mark", "search=%3F"),
        query("a search for an asterisk", "search=*"),
        query("a search for a bracket", "search=%5Bspecial%5D"),
        query("a search for a percent sign", "search=100%25"),
        query("a search for an underscore", "search=_"),
        query("a search for a backslash", f"search=%5C&{EVERY}"),
        query("a search for an ISIN in lower case", "search=de0007"),
        query("a search for part of an ISIN", f"search=IE00B&{EVERY}"),
        query("an ISIN search among accounts", "search=DE0007&product_type=ACCOUNT"),
        query("an ISIN search among funds", "search=IE00B&product_type=FUND"),
        query("an ISIN search among unlabeled", "search=DE0007&unlabeled=true"),
        query("a search with surrounding spaces", "search=++zinsen++"),
        query("a search of spaces only", "search=+++&limit=3"),
        query("a long search is cut", "search=" + "a" * 150),
        query(
            "a search cut before a space, which is stripped again",
            "search=" + "x" * 99 + "+y",
        ),
        query("an empty search", "search=&limit=3"),
        query(
            "every filter at once",
            f"entity={TR}&type=OUTFLOW&type=INFLOW&from_date=2026-03-01&"
            f"to_date=2026-03-09&search=a&exclude_label={SALARY}&limit=20",
        ),
        query("other parameters are ignored", "real=false&entities=x&stats=true"),
        passed_on("values only Python reads", EVERY, "portfolio_invalid"),
    ]
    for number, description, _, _, answered in ledger.INVALID_TXS:
        text = f"entity={ledger.invalid_tx_entity(number)}"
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


DATES = [
    "2026-01-01",
    "2026-01-01T10:20",
    "2026-01-01T10:20:30",
    "2026-01-01T10:20:30.5",
    "2026-01-01T10:20:30,123",
    "2026-01-01T10:20:30.000001",
    "2026-01-01T10:20:30.000000",
    "2026-01-01T10:20:30.1234567",
    "2026-01-01T10:20:30.",
    "2026-01-01T10:20:30Z",
    "2026-01-01T10:20:30z",
    "2026-01-01T10:20Z",
    "2026-01-01T10:20:30+01:00",
    "2026-01-01T10:20:30-09:30",
    "2026-01-01T10:20:30+0100",
    "2026-01-01T10:20:30-00:00",
    "2026-01-01T10:20:30+00:00",
    "2026-01-01T10:20:30+23:59",
    "2026-01-01T10:20:30+24:00",
    "2026-01-01T10:20:30+01",
    "2026-01-01T10:20:30+01:00:00",
    "2026-01-01 10:20:30",
    "2026-01-01t10:20:30",
    "2026-01-01_10:20:30",
    "2026-01-01x10:20:30",
    "2026-01-01T23:59:59.999999",
    "2026-01-01T24:00:00",
    "2026-01-01T10:60:00",
    "2026-01-01T10:20:60",
    "2026-01-01T10",
    "2026-01-01T1:20",
    "2024-02-29",
    "2026-02-29",
    "2026-02-30",
    "2026-13-01",
    "0000-01-01",
    "0001-01-01",
    "9999-12-31",
    "9999-12-31T23:59:59.999999",
    "2026-1-01",
    " 2026-01-01",
    "2026-01-01 ",
    "20260101",
    "1700000000",
    "1700000000.5",
    "-1",
    "2026-W01-1",
    "2026-01-01T10:20:30.5Z",
    "",
    "now",
    "٢٠٢٦-٠١-٠١",
]


def _dates():
    entries = []
    for text in DATES:
        try:
            value = TransactionQueryRequest(from_date=text).from_date
            outcome = value.isoformat()
        except Exception:  # noqa: BLE001 - every failure is recorded
            outcome = None
        entries.append([text, outcome])
    return entries


SEARCHES = [
    "cafe",
    "Café",
    "ÉLAN",
    "straße",
    "ß",
    "İstanbul",
    "ﬁ",
    "Åå",
    "[*?]",
    "100%_\\",
    "ǅ",
    "Ωμέγα",
    "日本",
    "😀",
    "x-y z",
]


def _patterns():
    return [[text, _glob_pattern(text), _like_pattern(text)] for text in SEARCHES]


def functions():
    return {"dates": _dates(), "patterns": _patterns()}


SLICE = Slice(
    "transactions",
    (EMPTY, portfolio.PORTFOLIO, portfolio.PORTFOLIO_INVALID),
    register=register,
    cases=cases,
    functions=functions,
)
