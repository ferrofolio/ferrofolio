# SPDX-License-Identifier: AGPL-3.0-only
"""The real estate: GET /api/v1/real-estate.

The household database (household.py) holds two properties with flows of every
kind: a loan linked to the current loan position of an entity, which replaces the
flow's figures, a loan linked to one a newer position replaced, a loan stored with
its own figures, costs, supplies and rent; with purchase expenses, valuations and
rental data, and without. The flows database (periodic_flows.py) holds a property
with flows of every subtype linked to loans that no position has. The invalid household database holds a
property whose valuation date only pydantic reads.

The next date of each flow counts from today, which the recording fixes at
portfolio.TODAY and the Rust test sets as its clock.
"""

from datetime import date

from db_routes import household, periodic_flows, portfolio
from db_routes.harness import EMPTY, Slice, case

import application.use_cases.get_periodic_flows as get_periodic_flows_module
from application.use_cases.list_real_estate import ListRealEstateImpl
from infrastructure.controller.routes.list_real_estate import list_real_estate
from infrastructure.repository.position.position_repository import (
    PositionSQLRepository,
)
from infrastructure.repository.real_estate.real_estate_repository import (
    RealEstateRepository,
)


PATH = "/api/v1/real-estate"
TODAY = portfolio.TODAY


class FixedDate(date):
    @classmethod
    def today(cls):
        return TODAY


def register(app, client):
    use_case = ListRealEstateImpl(
        RealEstateRepository(client), PositionSQLRepository(client)
    )

    @app.route(PATH, methods=["GET"])
    async def real_estate_route():
        original = get_periodic_flows_module.date
        get_periodic_flows_module.date = FixedDate
        try:
            return await list_real_estate(use_case)
        finally:
            get_periodic_flows_module.date = original


def cases():
    def get(name, database, **options):
        return case(name, database, PATH, **options)

    return [
        get("no property", "empty"),
        get("properties", "household"),
        get("a query is ignored", "household", query="id=x"),
        get("a property whose flows are linked to loans of no position", "flows"),
        get(
            "a valuation date only pydantic reads",
            "household_invalid",
            compare="forwarded",
            passed_on=True,
        ),
        get(
            "no session while unlocked",
            "household",
            session="none",
            compare="forwarded",
        ),
        get(
            "unknown session while unlocked",
            "household",
            session="unknown",
            compare="forwarded",
        ),
        get("locked", "household", session="none", unlocked=False, compare="forwarded"),
        get(
            "locked with an ended session",
            "household",
            session="unknown",
            unlocked=False,
            compare="forwarded",
        ),
    ]


SLICE = Slice(
    "real_estate",
    (EMPTY, household.HOUSEHOLD, household.HOUSEHOLD_INVALID, periodic_flows.FLOWS),
    register=register,
    cases=cases,
    context={"today": TODAY.isoformat()},
)
