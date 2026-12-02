# SPDX-License-Identifier: AGPL-3.0-only
"""The money events: GET /api/v1/events.

The route joins four sources: the periodic contributions, the periodic flows, the
active pending flows and the maturities of real estate crowdfunding, factoring and
deposits. The databases of the contributions, the flows and the pending flows hold
each source in many forms; the portfolio database (portfolio.py, ledger.py) holds
all four, with events of different sources on the same day and with the same
name, so that their order shows. The cases read ranges of days in the spellings
`date.fromisoformat` reads, and the ranges the route rejects.

The route reads the clock: the next dates of contributions and flows, the
maturities that have not passed, and the profitability of factoring and real
estate crowdfunding count from today. Three slices record the same cases on three
days, which the Rust test sets as its clock: today, the day a factoring investment
matures and the day a real estate extension ends.
"""

from datetime import date, datetime

from db_routes import contributions, pending_flows, periodic_flows, portfolio
from db_routes.harness import EMPTY, Slice, case

import application.use_cases.get_contributions as get_contributions_module
import application.use_cases.get_money_events as get_money_events_module
import application.use_cases.get_periodic_flows as get_periodic_flows_module
import domain.profitability as profitability_module
from application.use_cases.get_contributions import GetContributionsImpl
from application.use_cases.get_money_events import GetMoneyEventsImpl
from application.use_cases.get_periodic_flows import GetPeriodicFlowsImpl
from application.use_cases.query_pending_flows import QueryPendingFlowsImpl
from infrastructure.controller.routes.get_money_events import get_money_events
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

PATH = "/api/v1/events"


def _clock(today):
    class FixedDate(date):
        @classmethod
        def today(cls):
            return today

    class FixedDateTime(datetime):
        @classmethod
        def now(cls, tz=None):
            return datetime(today.year, today.month, today.day, 12, tzinfo=tz)

    return FixedDate, FixedDateTime


def _register(today):
    fixed_date, fixed_datetime = _clock(today)

    def register(app, client):
        entities = EntitySQLRepository(client)
        use_case = GetMoneyEventsImpl(
            GetContributionsImpl(AutoContributionsSQLRepository(client), entities),
            GetPeriodicFlowsImpl(PeriodicFlowRepository(client)),
            QueryPendingFlowsImpl(PendingFlowRepository(client)),
            entities,
            PositionSQLRepository(client),
        )

        @app.route(PATH, methods=["GET"])
        async def money_events_route():
            # Every module that reads the clock answers this slice's day, also
            # those the contributions and flows slices fix at their own.
            patched = [
                (get_money_events_module, "date", fixed_date),
                (get_contributions_module, "date", fixed_date),
                (get_periodic_flows_module, "date", fixed_date),
                (profitability_module, "datetime", fixed_datetime),
            ]
            originals = [getattr(module, name) for module, name, _ in patched]
            for module, name, value in patched:
                setattr(module, name, value)
            try:
                return await get_money_events(use_case)
            finally:
                for (module, name, _), original in zip(patched, originals):
                    setattr(module, name, original)

    return register


def _cases(ranges):
    def get(name, database, **options):
        return case(name, database, PATH, **options)

    def events(name, database, start, end, **options):
        return get(name, database, query=f"from_date={start}&to_date={end}", **options)

    def passed_on(name, database, start, end):
        return events(name, database, start, end, compare="forwarded", passed_on=True)

    entries = [events("no events", "empty", "2026-01-01", "2030-12-31")]
    for name, (start, end) in ranges.items():
        entries.append(events(name, "portfolio", start, end))
    entries += [
        events(
            "every contribution in a year", "contributions", "2026-01-01", "2027-12-31"
        ),
        events("every periodic flow in a year", "flows", "2026-01-01", "2027-12-31"),
        # The next date of a flow leaves the calendar, which Python answers with
        # 500.
        passed_on(
            "periodic flows up to the end of the calendar",
            "flows",
            "9999-12-01",
            "9999-12-31",
        ),
        events("every pending flow", "pending_flows", "0001-01-01", "9999-12-31"),
        events(
            "pending flows with huge amounts",
            "pending_flows_huge",
            "0001-01-01",
            "9999-12-31",
        ),
        passed_on(
            "a contribution only Python reads",
            "contributions_invalid",
            "2026-01-01",
            "2027-12-31",
        ),
        passed_on(
            "a periodic flow only Python reads",
            "flows_invalid",
            "2026-01-01",
            "2027-12-31",
        ),
        passed_on(
            "a pending flow only Python reads",
            "pending_flows_invalid",
            "2026-01-01",
            "2027-12-31",
        ),
        events("a day as a compact date", "portfolio", "20261118", "20261231"),
        events("days as ISO weeks", "portfolio", "2026-W47-3", "2027W021"),
        events("the same day", "portfolio", "2027-01-15", "2027-01-15"),
        events("a reversed range", "portfolio", "2026-12-31", "2026-12-30"),
        events("a day that does not exist", "portfolio", "2026-02-30", "2026-03-01"),
        events(
            "a time instead of a day", "portfolio", "2026-11-18T00:00", "2026-12-31"
        ),
        events("an invalid end", "portfolio", "2026-11-18", "soon"),
        get("no range", "portfolio"),
        get("no end", "portfolio", query="from_date=2026-11-18"),
        get("no start", "portfolio", query="to_date=2026-11-18"),
        get("an empty start", "portfolio", query="from_date=&to_date=2026-11-18"),
        get(
            "the first of repeated values",
            "portfolio",
            query="from_date=2026-11-18&to_date=2027-12-31&from_date=x&to_date=y",
        ),
        get(
            "other parameters are ignored",
            "portfolio",
            query="from_date=2026-11-18&to_date=2026-12-31&type=MATURITY",
        ),
    ]
    # A valid range, so that Python answers from its session guard and data state,
    # not from the parameters it reads first.
    year = "from_date=2026-11-18&to_date=2027-11-18"
    entries += [
        get(
            "no session while unlocked",
            "portfolio",
            query=year,
            session="none",
            compare="forwarded",
        ),
        get(
            "unknown session while unlocked",
            "portfolio",
            query=year,
            session="unknown",
            compare="forwarded",
        ),
        get(
            "locked",
            "portfolio",
            query=year,
            session="none",
            unlocked=False,
            compare="forwarded",
        ),
        get(
            "locked with an ended session",
            "portfolio",
            query=year,
            session="unknown",
            unlocked=False,
            compare="forwarded",
        ),
    ]
    return entries


SCENARIOS = (
    EMPTY,
    portfolio.PORTFOLIO,
    contributions.CONTRIBUTIONS,
    contributions.INVALID,
    periodic_flows.FLOWS,
    periodic_flows.INVALID,
    pending_flows.FLOWS,
    pending_flows.INVALID,
    pending_flows.HUGE_SUMS,
)


def _slice(name, today, ranges):
    return Slice(
        name,
        SCENARIOS,
        register=_register(today),
        cases=lambda: _cases(ranges),
        context={"today": today.isoformat()},
    )


SLICE = _slice(
    "money_events",
    portfolio.TODAY,
    {
        "the next year": ("2026-11-18", "2027-11-18"),
        "the rest of the year": ("2026-11-18", "2026-12-31"),
        "the past": ("2020-01-01", "2026-11-17"),
        "today": ("2026-11-18", "2026-11-18"),
        "a day of three sources": ("2026-12-15", "2026-12-15"),
        "five years": ("2026-01-01", "2031-12-31"),
    },
)

# The factoring investment "Invoice B" matures on this day, which counts.
ON_MATURITY = _slice(
    "money_events_on_maturity",
    date(2027, 1, 15),
    {
        "the next year": ("2027-01-15", "2028-01-15"),
        "today": ("2027-01-15", "2027-01-15"),
        "before today": ("2026-01-01", "2027-01-14"),
    },
)

# The extension of the real estate investment "Flats" ends on this day, which
# counts; the deposit has matured.
ON_EXTENSION_END = _slice(
    "money_events_on_extension_end",
    date(2027, 6, 30),
    {
        "the next year": ("2027-06-30", "2028-06-30"),
        "today": ("2027-06-30", "2027-06-30"),
        "three years": ("2027-01-01", "2029-12-31"),
    },
)
