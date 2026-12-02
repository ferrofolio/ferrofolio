# SPDX-License-Identifier: AGPL-3.0-only
"""The cash flow: GET /api/v1/cashflow and GET /api/v1/cashflow/recurring.

The household database (household.py) holds two years of movements, flows,
contributions, investments and ignored movements; the portfolio database
(portfolio.py, ledger.py) a few movements in two currencies with labels of every
origin; the invalid portfolio database one transaction per entity that Python reads
differently or fails on. The cases read ranges by month and by day, with and
without entity filters, in the spellings of the parameters the routes accept and
those they reject.

Both routes convert amounts with the stored exchange rates. The recording gives
the use cases the rates of the refresh Python makes when it starts, against the
fake upstream of the market data (market.WarmRates); the Rust test refreshes its
rates against the same answers, so that both convert with identical rates. An
amount in a currency without a rate is left out by both.

The recurring movements count back from today, which the recording fixes at
portfolio.TODAY and the Rust test sets as its clock. `functions` records the keys
`counterparty_key` gives names and counterparties in many scripts, for inputs no
database row could show.
"""

from datetime import datetime
from uuid import UUID

from db_routes import household, ledger, portfolio
from db_routes.harness import EMPTY, Slice, case
from db_routes.market import WarmRates, warm_context

import application.use_cases.get_recurring_movements as recurring_module
from application.use_cases.get_cashflow_summary import GetCashflowSummaryImpl
from application.use_cases.get_recurring_movements import GetRecurringMovementsImpl
from domain.cashflow import counterparty_key
from infrastructure.controller.routes.cashflow_summary import cashflow_summary
from infrastructure.controller.routes.recurring_movements import recurring_movements
from infrastructure.repository.auto_contributions.auto_contributions_repository import (
    AutoContributionsSQLRepository,
)
from infrastructure.repository.cashflow.ignored_recurring_movement_repository import (
    IgnoredRecurringMovementRepository,
)
from infrastructure.repository.earnings_expenses.periodic_flow_repository import (
    PeriodicFlowRepository,
)
from infrastructure.repository.entity.entity_repository import EntitySQLRepository
from infrastructure.repository.labeling.label_repository import LabelRepository
from infrastructure.repository.transaction.transaction_repository import (
    TransactionSQLRepository,
)


PATH = "/api/v1/cashflow"
RECURRING_PATH = "/api/v1/cashflow/recurring"
TODAY = portfolio.TODAY


class FixedDateTime(datetime):
    @classmethod
    def now(cls, tz=None):
        return datetime(TODAY.year, TODAY.month, TODAY.day, 12, tzinfo=tz)


def register(app, client):
    rates = WarmRates()
    transactions = TransactionSQLRepository(client)
    labels = LabelRepository(client)
    entities = EntitySQLRepository(client)
    flows = PeriodicFlowRepository(client)
    summary = GetCashflowSummaryImpl(
        transactions,
        labels,
        entities,
        rates,
        flows,
        AutoContributionsSQLRepository(client),
    )
    recurring = GetRecurringMovementsImpl(
        transactions,
        labels,
        entities,
        flows,
        rates,
        IgnoredRecurringMovementRepository(client),
    )

    @app.route(PATH, methods=["GET"])
    async def cashflow_route():
        return await cashflow_summary(summary)

    @app.route(RECURRING_PATH, methods=["GET"])
    async def recurring_route():
        original = recurring_module.datetime
        recurring_module.datetime = FixedDateTime
        try:
            return await recurring_movements(recurring)
        finally:
            recurring_module.datetime = original


TR = str(portfolio.TR)
BIN = str(portfolio.BIN)
BTC = str(portfolio.BTC)
OLD_BANK = str(household.OLD_BANK)
# Two ranges without the December dividend in USD, in either period.
SUMMER = "from_date=2026-06-01&to_date=2026-10-31"
YEAR = "from_date=2026-01-01&to_date=2026-11-18"


# Invalid transactions whose rows the selection of the cash flow never reads: a
# type it does not ask for, and dates outside every range as text.
NOT_SELECTED = {
    "an unknown transaction type",
    "a date that is not ISO 8601",
    "a date stored as a number",
}


def cases():
    def get(name, database, query=None, **options):
        return case(name, database, PATH, query=query, **options)

    def summary(name, query, database="household", **options):
        return get(name, database, f"currency=EUR&{query}", **options)

    def passed_on(name, query, database="household", path=PATH):
        return case(
            name, database, path, query=query, compare="forwarded", passed_on=True
        )

    def recurring(name, query="currency=EUR", database="household", **options):
        if not name.startswith("recurring: "):
            name = f"recurring: {name}"
        return case(name, database, RECURRING_PATH, query=query, **options)

    entries = [
        summary("nothing", SUMMER, "empty"),
        summary("by month", SUMMER),
        summary("by day", f"{SUMMER}&granularity=day"),
        summary("by month spelled in lower case", f"{SUMMER}&granularity=month"),
        summary("up to today", "from_date=2026-06-10&to_date=2026-11-18"),
        summary("one day", "from_date=2026-08-01&to_date=2026-08-01"),
        summary(
            "one day by day", "from_date=2026-07-04&to_date=2026-07-15&granularity=DAY"
        ),
        summary("the longest range", "from_date=2040-01-10&to_date=2050-01-17"),
        summary("a range in the future", "from_date=2030-01-01&to_date=2030-01-31"),
        summary("one entity", f"{SUMMER}&entity={TR}"),
        summary("two entities", f"{SUMMER}&entity={TR}&entity={BIN}"),
        summary(
            "an entity in upper case and braces", f"{SUMMER}&entity={{{BIN.upper()}}}"
        ),
        summary("a disabled entity", f"{SUMMER}&entity={OLD_BANK}"),
        summary(
            "an unknown entity", f"{SUMMER}&entity=00000000-0000-0000-0000-000000000000"
        ),
        summary("an empty entity list is ignored", f"{SUMMER}&entity"),
        summary(
            "the portfolio in March by entity",
            f"from_date=2026-03-01&to_date=2026-03-31&entity={TR}",
            "portfolio",
        ),
        summary(
            "the portfolio by day of a manual bank",
            f"from_date=2026-02-01&to_date=2026-03-31&granularity=DAY&entity={portfolio.MANUAL_BANK}",
            "portfolio",
        ),
        summary("days as compact dates", "from_date=20260601&to_date=20261031"),
        summary("days as ISO weeks", "from_date=2026-W23-1&to_date=2026W445"),
        get(
            "the currency in lower case with spaces",
            "household",
            f"currency=%20eur%20&{SUMMER}",
        ),
        get(
            "the first of repeated values",
            "household",
            f"currency=EUR&{SUMMER}&currency=USD&from_date=x",
        ),
        # Rejected before the database is read.
        get("no currency", "household", SUMMER),
        get("an empty currency", "household", f"currency=&{SUMMER}"),
        get("a blank currency", "household", f"currency=%20%09&{SUMMER}"),
        summary("no start", "to_date=2026-10-31"),
        summary("no end", "from_date=2026-06-01"),
        summary("no range", "granularity=DAY"),
        summary("an invalid start", "from_date=June&to_date=2026-10-31"),
        summary("a day that does not exist", "from_date=2026-02-30&to_date=2026-10-31"),
        summary(
            "a time instead of a day", "from_date=2026-06-01T00:00&to_date=2026-10-31"
        ),
        summary("an empty end", "from_date=2026-06-01&to_date="),
        summary("an invalid entity", f"{SUMMER}&entity=not-a-uuid"),
        summary("an entity with a prefix", f"{SUMMER}&entity=urn:uuid:{TR}"),
        summary("an invalid granularity", f"{SUMMER}&granularity=WEEK"),
        summary("an empty granularity", f"{SUMMER}&granularity="),
        summary("the start after the end", "from_date=2026-10-31&to_date=2026-06-01"),
        summary("a range one day too long", "from_date=2040-01-10&to_date=2050-01-18"),
        summary("the currency is checked first", "from_date=x", "household"),
        summary("the start is checked before the entity", "from_date=x&entity=y"),
        summary(
            "the entity is checked before the granularity",
            f"{SUMMER}&entity=y&granularity=x",
        ),
        summary(
            "the granularity is checked before the order",
            "from_date=2026-10-31&to_date=2026-06-01&granularity=x",
        ),
        # Requests that need a rate, converted with the warm-up's rates.
        get("another currency", "household", f"currency=USD&{SUMMER}"),
        get("a currency without rates", "household", f"currency=GBP&{SUMMER}"),
        get("an unknown currency", "household", f"currency=XYZ&{SUMMER}"),
        summary("a range with the dividend", "from_date=2025-12-01&to_date=2025-12-31"),
        summary("a previous period with the dividend", YEAR),
        summary(
            "ten years with the dividends", "from_date=2016-12-31&to_date=2026-11-18"
        ),
        summary(
            "the portfolio in March",
            "from_date=2026-03-01&to_date=2026-03-31",
            "portfolio",
        ),
        get("the portfolio in dollars", "portfolio", f"currency=usd&{YEAR}"),
        passed_on(
            "a granularity in another script",
            f"currency=EUR&{SUMMER}&granularity=mo%C3%B1th",
        ),
        passed_on("a currency in another script", f"currency=%C3%A9ur&{SUMMER}"),
    ]
    for number, description, kind, _, answers in ledger.INVALID_TXS:
        if kind != "account":
            continue
        answers = answers or description in NOT_SELECTED
        query = (
            "currency=EUR&from_date=2025-12-01&to_date=2026-01-31"
            f"&entity={ledger.invalid_tx_entity(number)}"
        )
        if answers:
            entries.append(summary(description, query[13:], "portfolio_invalid"))
        else:
            entries.append(passed_on(description, query, "portfolio_invalid"))
    entries += [
        recurring("nothing", database="empty"),
        recurring("a filter by type", "currency=EUR&type=OUTFLOW"),
        recurring(
            "incoming only, in lower case", f"currency=EUR&type=inflow&entity={TR}"
        ),
        recurring("the main entities", f"currency=EUR&entity={TR}&entity={BIN}"),
        recurring("one entity", f"currency=EUR&entity={BIN}"),
        recurring("a disabled entity", f"currency=EUR&entity={OLD_BANK}"),
        recurring("a short lookback", f"currency=EUR&lookback_months=6&entity={TR}"),
        recurring(
            "a lookback below the minimum",
            "currency=EUR&lookback_months=-5&type=OUTFLOW",
        ),
        recurring(
            "a lookback above the maximum",
            "currency=EUR&lookback_months=1000&type=OUTFLOW",
        ),
        recurring(
            "a lookback with spaces and digits of another script",
            "currency=EUR&lookback_months=%20%D9%A1%D9%A2%20&type=OUTFLOW",
        ),
        recurring(
            "a lookback with underscores",
            "currency=EUR&lookback_months=1_2&type=OUTFLOW",
        ),
        recurring("the portfolio", f"currency=EUR&entity={TR}", "portfolio"),
        recurring("the currency in lower case", "currency=%20eur&type=OUTFLOW"),
        recurring("an empty type", "currency=EUR&type=&entity=" + TR),
        recurring("no currency", "type=OUTFLOW"),
        recurring("an invalid lookback", "currency=EUR&lookback_months=two"),
        recurring("a lookback with a fraction", "currency=EUR&lookback_months=1.5"),
        recurring("an empty lookback", "currency=EUR&lookback_months="),
        recurring("an invalid type", "currency=EUR&type=TRANSFER"),
        recurring("a type that is no movement", "currency=EUR&type=fee"),
        recurring("an invalid entity", "currency=EUR&entity=nope"),
        recurring(
            "the lookback is checked before the entity",
            "currency=EUR&lookback_months=x&entity=y",
        ),
        recurring(
            "the entity is checked before the type", "currency=EUR&entity=y&type=x"
        ),
        recurring("every movement, with one in USD"),
        recurring("another currency", f"currency=USD&entity={TR}"),
        recurring("dollars, every movement", "currency=USD"),
        recurring("a currency without rates", "currency=GBP"),
        passed_on(
            "recurring: a lookback beyond 64 bits",
            "currency=EUR&lookback_months=99999999999999999999",
            path=RECURRING_PATH,
        ),
        passed_on(
            "recurring: a type in another script",
            "currency=EUR&type=%C3%AFnflow",
            path=RECURRING_PATH,
        ),
        passed_on(
            "recurring: an ignored movement only Python reads",
            "currency=EUR",
            "household_invalid",
            path=RECURRING_PATH,
        ),
    ]
    for number, description, kind, _, answers in ledger.INVALID_TXS:
        if kind != "account":
            continue
        answers = answers or description in NOT_SELECTED
        query = (
            f"currency=EUR&lookback_months=36&entity={ledger.invalid_tx_entity(number)}"
        )
        name = f"recurring: {description}"
        if answers:
            entries.append(recurring(name, query, "portfolio_invalid"))
        else:
            entries.append(
                passed_on(name, query, "portfolio_invalid", path=RECURRING_PATH)
            )
    for path, query in (
        (PATH, SUMMER + "&currency=EUR"),
        (RECURRING_PATH, "currency=EUR&type=OUTFLOW"),
    ):
        prefix = "recurring: " if path == RECURRING_PATH else ""
        entries += [
            case(
                f"{prefix}no session while unlocked",
                "household",
                path,
                query=query,
                session="none",
                compare="forwarded",
            ),
            case(
                f"{prefix}unknown session while unlocked",
                "household",
                path,
                query=query,
                session="unknown",
                compare="forwarded",
            ),
            case(
                f"{prefix}locked",
                "household",
                path,
                query=query,
                session="none",
                unlocked=False,
                compare="forwarded",
            ),
            case(
                f"{prefix}locked with an ended session",
                "household",
                path,
                query=query,
                session="unknown",
                unlocked=False,
                compare="forwarded",
            ),
        ]
    return entries


class _Tx:
    def __init__(self, counterparty, name):
        self.counterparty = counterparty
        self.name = name


KEY_INPUTS = [
    (None, None),
    ("", ""),
    (None, "Name only"),
    ("", "Empty counterparty"),
    ("ACME GmbH 4711", "x"),
    ("  Viel\tLeerraum　Shop ", None),
    ("\x1c\x1dSeparators\x1e\x1f", None),
    ("Line Separator\x85Next", None),
    ("Zahnärztin Dr. Müller-Lüdenscheidt", None),
    ("İSTANBUL Kebap_Haus", None),
    ("ı dotless", None),
    ("ﬁnanzamt ﬀ ﬃ", None),
    ("Ⅻ Ⅳ ½ ² ³ ¹", None),
    ("ＡＤＡＣ ｅ．Ｖ．", None),
    ("Straße ẞ", None),
    ("ΣΊΣΥΦΟΣ ς", None),
    ("ŉ ǅ ǈ", None),
    ("Ǆ ﬆ ﬅ", None),
    ("日本料理 さくら", None),
    ("한국 은행", None),
    ("٣٤ ۵ ९", None),
    ("a_b__c", None),
    ("emoji 🎉 shop 👨‍👩‍👧", None),
    ("Price? [special] *100%_off", None),
    ("Zürich_Ver%sicherung\\AG", None),
    ("é ä combining", None),
    ("́̈ leading marks", None),
    ("Ꭰ Cherokee ꭰ", None),
    ("x" * 59 + " y", None),
    ("x" * 60 + "y", None),
    ("y " * 40, None),
    ("ß" * 400 + "tail", None),
    ("Ä" * 600, None),
    ("ǰ ΐ ΰ ẖ", None),
    ("­ soft hyphen ​ zero width", None),
    ("ℌ ℍ ℑ ℜ ℝ ™ ℡ ㎏", None),
    ("ⓐ ⓑ ⒜", None),
]


def _samples():
    """Strings of code points from across Unicode, so that the tables Rust
    generates from Python's Unicode database are compared broadly."""
    samples = []
    step = 211
    code = 0x80
    while code <= 0x10FFFF:
        chunk = []
        for offset in range(0, 48 * 7, 7):
            point = code + offset
            if point > 0x10FFFF:
                break
            if 0xD800 <= point <= 0xDFFF:
                continue
            chunk.append(chr(point))
        samples.append("".join(chunk))
        code += step * 48 if code > 0x3FFFF else step * 4
    return samples


def _label_sets():
    """Lists of label ids in the order a transaction has them, of every size up
    to twelve, from the household's labels and random ones."""
    import random

    generator = random.Random(20261118)
    own = [label_id for label_id, *_ in household.LABELS]
    lists = [own[:size] for size in range(1, len(own) + 1)]
    lists += [list(reversed(own))]
    for size in range(1, 13):
        for _ in range(4):
            lists.append([UUID(int=generator.getrandbits(128)) for _ in range(size)])
    return lists


def functions():
    inputs = KEY_INPUTS + [(sample, None) for sample in _samples()]
    return {
        "set_orders": [
            [[str(label) for label in labels], [str(label) for label in {*labels}]]
            for labels in _label_sets()
        ],
        "counterparty_keys": [
            [counterparty, name, counterparty_key(_Tx(counterparty, name))]
            for counterparty, name in inputs
        ],
    }


SLICE = Slice(
    "cashflow",
    (
        EMPTY,
        household.HOUSEHOLD,
        household.HOUSEHOLD_INVALID,
        portfolio.PORTFOLIO,
        portfolio.PORTFOLIO_INVALID,
    ),
    register=register,
    cases=cases,
    functions=functions,
    context={"today": TODAY.isoformat(), **warm_context()},
)
