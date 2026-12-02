# SPDX-License-Identifier: AGPL-3.0-only
"""The writes of manual data (slice P6): the periodic and pending flows, the
crypto wallets, the manual transactions and the manual history.

Every case runs against a fresh copy of its database, as in `writes.py`, and the
fixtures record the answer and what the request changed in the database
(`harness.changes`). Rust must answer the same and leave the same rows; a request
Rust passes on to Python must leave its database unchanged.

The flows use the databases of their reading routes: the periodic flows one with
a label, flows linked to a real estate (one a loan keeps in step) and flows in
spellings Python reads but does not write; the pending flows one with flows of
every status, with aware and naive times of their last status change. The
writes of manual transactions and history read the clock, which the recording
fixes at noon of TODAY (`context`, set by the Rust test as its clock): the manual
database holds an import of that day, the portfolio database an earlier one.
"""

import functools
import tempfile
from datetime import datetime
from pathlib import Path

import application.use_cases.manual_transaction_common as manual_transaction_common
import application.use_cases.update_contributions as update_contributions_module

from application.use_cases.delete_pending_flow import DeletePendingFlowImpl
from application.use_cases.delete_real_estate import DeleteRealEstateImpl
from application.use_cases.delete_periodic_flow import DeletePeriodicFlowImpl
from application.use_cases.save_pending_flow import SavePendingFlowImpl
from application.use_cases.save_periodic_flow import SavePeriodicFlowImpl
from application.use_cases.update_pending_flow import UpdatePendingFlowImpl
from application.use_cases.update_periodic_flow import UpdatePeriodicFlowImpl
from infrastructure.controller.routes.delete_pending_flow import delete_pending_flow
from infrastructure.controller.routes.delete_real_estate import delete_real_estate
from infrastructure.file_storage.local_file_storage import LocalFileStorage
from infrastructure.repository.real_estate.real_estate_repository import (
    RealEstateRepository,
)
from infrastructure.controller.routes.delete_periodic_flow import delete_periodic_flow
from infrastructure.controller.routes.save_pending_flow import save_pending_flow
from infrastructure.controller.routes.save_periodic_flow import save_periodic_flow
from infrastructure.controller.routes.update_pending_flow import update_pending_flow
from infrastructure.controller.routes.update_periodic_flow import update_periodic_flow
from infrastructure.repository.earnings_expenses.pending_flow_repository import (
    PendingFlowRepository,
)
from infrastructure.repository.earnings_expenses.periodic_flow_repository import (
    PeriodicFlowRepository,
)
from infrastructure.repository.labeling.label_repository import LabelRepository

from application.use_cases.delete_crypto_wallet import (
    DeleteCryptoWalletConnectionImpl,
)
from application.use_cases.delete_manual_historic_entry import (
    DeleteManualHistoricEntryImpl,
)
from application.use_cases.delete_manual_transaction import (
    DeleteManualTransactionImpl,
)
from application.use_cases.update_contributions import UpdateContributionsImpl
from application.use_cases.update_crypto_wallet import (
    UpdateCryptoWalletConnectionImpl,
)
from infrastructure.controller.routes.delete_crypto_wallet import delete_crypto_wallet
from infrastructure.controller.routes.delete_manual_historic_entry import (
    delete_manual_historic_entry,
)
from infrastructure.controller.routes.delete_manual_transaction import (
    delete_manual_transaction,
)
from infrastructure.controller.routes.update_contributions import (
    update_contributions,
)
from infrastructure.controller.routes.update_crypto_wallet import update_crypto_wallet
from infrastructure.repository.auto_contributions.auto_contributions_repository import (
    AutoContributionsSQLRepository,
)
from infrastructure.repository.entity.entity_repository import EntitySQLRepository
from infrastructure.repository.crypto.crypto_wallet_repository import (
    CryptoWalletRepository,
)
from infrastructure.repository.db.transaction_handler import TransactionHandler
from infrastructure.repository.historic.historic_repository import (
    HistoricSQLRepository,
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

from db_routes import (
    contributions,
    ledger,
    manual,
    pending_flows,
    periodic_flows,
    portfolio,
)
from db_routes.manual import MANUAL, TODAY
from db_routes.harness import EMPTY, Slice, case
from db_routes import household
from db_routes.household import HOUSEHOLD

PERIODIC_PATH = "/api/v1/flows/periodic"
PENDING_PATH = "/api/v1/flows/pending"
CONTRIBUTIONS_PATH = "/api/v1/data/manual/contributions"
REAL_ESTATE_PATH = "/api/v1/real-estate"
TRANSACTIONS_PATH = "/api/v1/data/manual/transactions"
HISTORIC_PATH = "/api/v1/historic"
WALLET_PATH = "/api/v1/crypto-wallet"
UNKNOWN = "00000000-0000-4000-8000-000000000000"


def periodic(number: int) -> str:
    return f"f1000000-0000-4000-8000-{number:012d}"


def pending(number: int) -> str:
    return f"f4000000-0000-4000-8000-{number:012d}"


class FixedDateTime(datetime):
    """`datetime.now(tz)` at noon of TODAY."""

    @classmethod
    def now(cls, tz=None):
        return datetime(TODAY.year, TODAY.month, TODAY.day, 12, tzinfo=tz)


# The modules whose clock the routes read, each with the name it reads it by.
CLOCKS = [
    (manual_transaction_common, "datetime"),
    (update_contributions_module, "datetime"),
]


def _fixed_clock(handler):
    """Runs a route with every clock of CLOCKS at noon of TODAY."""

    @functools.wraps(handler)
    async def run(*args, **kwargs):
        originals = [getattr(module, name) for module, name in CLOCKS]
        for module, name in CLOCKS:
            setattr(module, name, FixedDateTime)
        try:
            return await handler(*args, **kwargs)
        finally:
            for (module, name), original in zip(CLOCKS, originals):
                setattr(module, name, original)

    return run


def register(app, client):
    labels = LabelRepository(client)
    periodic_repository = PeriodicFlowRepository(client)
    pending_repository = PendingFlowRepository(client)
    save_periodic_uc = SavePeriodicFlowImpl(periodic_repository, labels)
    update_periodic_uc = UpdatePeriodicFlowImpl(periodic_repository, labels)
    delete_periodic_uc = DeletePeriodicFlowImpl(periodic_repository)
    save_pending_uc = SavePendingFlowImpl(pending_repository)
    update_pending_uc = UpdatePendingFlowImpl(pending_repository)
    delete_pending_uc = DeletePendingFlowImpl(pending_repository)

    handler = TransactionHandler(client)
    transactions = TransactionSQLRepository(client)
    imports = VirtualImportRepository(client)
    historic = HistoricSQLRepository(client)
    wallets = CryptoWalletRepository(client)
    delete_tx_uc = DeleteManualTransactionImpl(transactions, imports, handler)
    delete_entry_uc = DeleteManualHistoricEntryImpl(
        historic, transactions, imports, handler
    )
    rename_wallet_uc = UpdateCryptoWalletConnectionImpl(wallets)
    delete_wallet_uc = DeleteCryptoWalletConnectionImpl(
        wallets, PositionSQLRepository(client), handler
    )

    # The uploaded files of the recording live in a directory of their own, which
    # holds none of the photos the databases name.
    files = LocalFileStorage(Path(tempfile.mkdtemp()), "/static")
    delete_real_estate_uc = DeleteRealEstateImpl(
        RealEstateRepository(client), periodic_repository, handler, files
    )

    @app.route(f"{REAL_ESTATE_PATH}/<real_estate_id>", methods=["DELETE"])
    async def delete_real_estate_route(real_estate_id):
        return await delete_real_estate(delete_real_estate_uc, real_estate_id)

    contributions_uc = UpdateContributionsImpl(
        EntitySQLRepository(client),
        AutoContributionsSQLRepository(client),
        imports,
        handler,
    )

    @app.route(CONTRIBUTIONS_PATH, methods=["POST"])
    @_fixed_clock
    async def contributions_route():
        return await update_contributions(contributions_uc)

    @app.route(f"{TRANSACTIONS_PATH}/<tx_id>", methods=["DELETE"])
    @_fixed_clock
    async def delete_tx_route(tx_id):
        return await delete_manual_transaction(delete_tx_uc, tx_id)

    @app.route(f"{HISTORIC_PATH}/<entry_id>", methods=["DELETE"])
    @_fixed_clock
    async def delete_entry_route(entry_id):
        return await delete_manual_historic_entry(delete_entry_uc, entry_id)

    @app.route(WALLET_PATH, methods=["PUT"])
    async def rename_wallet_route():
        return await update_crypto_wallet(rename_wallet_uc)

    @app.route(f"{WALLET_PATH}/<wallet_id>", methods=["DELETE"])
    async def delete_wallet_route(wallet_id):
        return await delete_crypto_wallet(delete_wallet_uc, wallet_id)

    @app.route(PERIODIC_PATH, methods=["POST"])
    async def save_periodic_route():
        return await save_periodic_flow(save_periodic_uc)

    @app.route(PERIODIC_PATH, methods=["PUT"])
    async def update_periodic_route():
        return await update_periodic_flow(update_periodic_uc)

    @app.route(f"{PERIODIC_PATH}/<flow_id>", methods=["DELETE"])
    async def delete_periodic_route(flow_id):
        return await delete_periodic_flow(delete_periodic_uc, flow_id)

    @app.route(PENDING_PATH, methods=["POST"])
    async def save_pending_route():
        return await save_pending_flow(save_pending_uc)

    @app.route(PENDING_PATH, methods=["PUT"])
    async def update_pending_route():
        return await update_pending_flow(update_pending_uc)

    @app.route(f"{PENDING_PATH}/<flow_id>", methods=["DELETE"])
    async def delete_pending_route(flow_id):
        return await delete_pending_flow(delete_pending_uc, flow_id)


def _write(method, path):
    def make(name, database, body=None, **options):
        compare = options.pop("compare", None)
        if compare is None:
            unforwarded = options.get("session", "valid") == "valid" and options.get(
                "unlocked", True
            )
            compare = (
                "full"
                if unforwarded and not options.get("passed_on", False)
                else "forwarded"
            )
        return case(
            f"{method}: {name}",
            database,
            path,
            method=method,
            body=body,
            compare=compare,
            **options,
        )

    return make


def _not_json(name, database, path, method):
    return case(
        f"{method}: {name}",
        database,
        path,
        method=method,
        raw_body="{}",
        content_type="text/plain",
        compare="forwarded",
        passed_on=True,
    )


PERIODIC = {
    "name": "Rent",
    "amount": 850.5,
    "currency": "EUR",
    "flow_type": "EXPENSE",
    "frequency": "MONTHLY",
    "category": "Housing",
    "since": "2026-01-31",
    "until": "2027-01-31",
    "icon": "house",
    "max_amount": "900",
    "label_id": periodic_flows.LABEL,
}


def periodic_cases():
    post = _write("POST", PERIODIC_PATH)
    put = _write("PUT", PERIODIC_PATH)

    def delete(name, database, flow_id, **options):
        return _write("DELETE", f"{PERIODIC_PATH}/{flow_id}")(name, database, **options)

    minimal = {
        "name": "Gym",
        "amount": "35",
        "currency": "EUR",
        "flow_type": "EXPENSE",
        "frequency": "WEEKLY",
        "since": "2026-03-01",
    }
    without = {key: value for key, value in PERIODIC.items() if key != "label_id"}
    return [
        post("a flow", "flows", PERIODIC),
        post("a minimal flow", "empty", minimal),
        post(
            "falsy optional fields",
            "empty",
            {**minimal, "until": "", "category": "", "max_amount": 0, "icon": ""},
        ),
        post("a zero maximum as text", "empty", {**minimal, "max_amount": "0"}),
        post("disabled", "empty", {**minimal, "enabled": False}),
        post("an integer amount", "empty", {**minimal, "amount": 12}),
        post("a week date", "empty", {**minimal, "since": "2026-W10-2"}),
        post("a basic date", "empty", {**minimal, "since": "20260301"}),
        post("an invalid date", "empty", {**minimal, "since": "2026-02-30"}),
        post("an invalid until", "empty", {**minimal, "until": "soon"}),
        post("no since", "empty", {k: v for k, v in minimal.items() if k != "since"}),
        post("no name", "empty", {k: v for k, v in minimal.items() if k != "name"}),
        post("no amount", "empty", {k: v for k, v in minimal.items() if k != "amount"}),
        post("a null amount", "empty", {**minimal, "amount": None}),
        post("a list amount", "empty", {**minimal, "amount": [1]}),
        post(
            "an amount Decimal reads",
            "empty",
            {**minimal, "amount": "abc"},
            passed_on=True,
        ),
        post(
            "an amount with trailing zeros",
            "empty",
            {**minimal, "amount": "35.50"},
        ),
        post("an unknown type", "empty", {**minimal, "flow_type": "GIFT"}),
        post("a null type", "empty", {**minimal, "flow_type": None}),
        post("a numeric frequency", "empty", {**minimal, "frequency": 5}),
        post("an unknown frequency", "empty", {**minimal, "frequency": "monthly"}),
        post(
            "no currency",
            "empty",
            {k: v for k, v in minimal.items() if k != "currency"},
        ),
        post("a label id that is a number", "empty", {**minimal, "label_id": 5}),
        post("an invalid label id", "empty", {**minimal, "label_id": "x"}),
        post("an unknown label", "flows", {**minimal, "label_id": UNKNOWN}),
        post(
            "an excluded label",
            "flows",
            {**minimal, "label_id": "<<label:internal_transfer>>"},
        ),
        post(
            "a braced label id",
            "flows",
            {**minimal, "label_id": "{" + periodic_flows.LABEL + "}"},
        ),
        post(
            "a name that is a number",
            "empty",
            {**minimal, "name": 5},
            passed_on=True,
        ),
        post(
            "a flag pydantic reads",
            "empty",
            {**minimal, "enabled": "yes"},
            passed_on=True,
        ),
        post(
            "a date pydantic reads",
            "empty",
            {**minimal, "since": 0},
            passed_on=True,
        ),
        post("a list", "empty", [1], passed_on=True),
        _not_json("no JSON content type", "empty", PERIODIC_PATH, "POST"),
        put("a flow", "flows", {**PERIODIC, "id": periodic(2)}),
        put("keeps its label", "flows", {**without, "id": periodic(1)}),
        put(
            "clears its label",
            "flows",
            {**without, "id": periodic(1), "label_id": None},
        ),
        put(
            "a flow a loan keeps in step",
            "flows",
            {**PERIODIC, "id": periodic(6), "name": "Mortgage"},
        ),
        put("a rent of a real estate", "flows", {**PERIODIC, "id": periodic(9)}),
        put(
            "a mortgage a loan keeps in step",
            "household",
            {
                **without,
                "id": "f6100000-0000-4000-8000-000000000030",
                "name": "Mortgage",
                "max_amount": None,
            },
        ),
        put("an unknown flow", "flows", {**PERIODIC, "id": UNKNOWN}),
        put(
            "an unknown flow keeps no label",
            "flows",
            {**without, "id": UNKNOWN},
        ),
        put(
            "an unknown label",
            "flows",
            {**PERIODIC, "id": periodic(2), "label_id": UNKNOWN},
        ),
        put("no id", "flows", PERIODIC),
        put("an invalid id", "flows", {**PERIODIC, "id": "x"}),
        put("an upper-case id", "flows", {**PERIODIC, "id": periodic(3).upper()}),
        put(
            "a flow stored in another spelling",
            "flows",
            {**without, "id": "f1000000-0000-4000-8000-000000000020"},
        ),
        put(
            "a flow whose flag pydantic reads",
            "flows_invalid",
            {**without, "id": "f2000000-0000-4000-8000-000000000001"},
            passed_on=True,
        ),
        put("a list", "flows", [1], passed_on=True),
        delete("a flow", "flows", periodic(3)),
        delete("a flow of a real estate", "flows", periodic(9)),
        delete("an unknown flow", "flows", UNKNOWN),
        delete("an invalid id", "flows", "x"),
        post("no session", "empty", minimal, session="none"),
        put("locked", "flows", PERIODIC, session="none", unlocked=False),
    ]


PENDING = {
    "name": "Car tax",
    "amount": "250",
    "currency": "EUR",
    "flow_type": "EXPENSE",
    "category": "Car",
    "status": "ACTIVE",
    "date": "2026-12-15",
    "icon": "car",
}


def pending_cases():
    post = _write("POST", PENDING_PATH)
    put = _write("PUT", PENDING_PATH)

    def delete(name, database, flow_id, **options):
        return _write("DELETE", f"{PENDING_PATH}/{flow_id}")(name, database, **options)

    minimal = {
        "name": "Bonus",
        "amount": 1500.5,
        "currency": "EUR",
        "flow_type": "EARNING",
    }
    return [
        post("a flow", "pending_flows", PENDING),
        post("a minimal flow", "empty", minimal),
        post("falsy fields", "empty", {**minimal, "date": "", "category": ""}),
        post("completed", "empty", {**minimal, "status": "COMPLETED"}),
        post("an unknown status", "empty", {**minimal, "status": "DONE"}),
        post("a null status", "empty", {**minimal, "status": None}),
        post("an invalid date", "empty", {**minimal, "date": "2026-13-01"}),
        post("no name", "empty", {k: v for k, v in minimal.items() if k != "name"}),
        post("a null amount", "empty", {**minimal, "amount": None}),
        post("an unknown type", "empty", {**minimal, "flow_type": "GIFT"}),
        post(
            "a category that is a number",
            "empty",
            {**minimal, "category": 5},
            passed_on=True,
        ),
        post("a list", "empty", [1], passed_on=True),
        _not_json("no JSON content type", "empty", PENDING_PATH, "POST"),
        put("the same status", "pending_flows", {**PENDING, "id": pending(1)}),
        put(
            "another status",
            "pending_flows",
            {**PENDING, "id": pending(1), "status": "COMPLETED"},
        ),
        put(
            "a naive time kept",
            "pending_flows",
            {**PENDING, "id": pending(6), "status": "DISABLED"},
        ),
        put("no time kept", "pending_flows", {**PENDING, "id": pending(2)}),
        put("an unknown flow", "pending_flows", {**PENDING, "id": UNKNOWN}),
        put("no id", "pending_flows", PENDING),
        put("an invalid id", "pending_flows", {**PENDING, "id": "nope"}),
        put(
            "a time pydantic reads",
            "pending_flows_invalid",
            {**PENDING, "id": "f5000000-0000-4000-8000-000000000001"},
            passed_on=True,
        ),
        delete("a flow", "pending_flows", pending(3)),
        delete("an unknown flow", "pending_flows", UNKNOWN),
        delete("an invalid id", "pending_flows", "x"),
        delete("no session", "pending_flows", pending(3), session="unknown"),
    ]


def wallet_cases():
    put = _write("PUT", WALLET_PATH)

    def delete(name, database, wallet_id, **options):
        return _write("DELETE", f"{WALLET_PATH}/{wallet_id}")(name, database, **options)

    eth = str(portfolio.W_ETH)
    return [
        put("a new name", "portfolio", {"id": eth, "name": "Hot ETH"}),
        put("an upper-case id", "portfolio", {"id": eth.upper(), "name": "Ü"}),
        put("an unknown wallet", "portfolio", {"id": UNKNOWN, "name": "x"}),
        put("no name", "portfolio", {"id": eth}),
        put("an empty name", "portfolio", {"id": eth, "name": ""}),
        put("no id", "portfolio", {"name": "x"}),
        put("an empty body", "portfolio", {}),
        put("an invalid id", "portfolio", {"id": "x", "name": "x"}),
        put(
            "a name that is a number",
            "portfolio",
            {"id": eth, "name": 5},
            passed_on=True,
        ),
        put("a list", "portfolio", [1], passed_on=True),
        delete("a wallet no position names", "manual", manual.WALLET),
        delete("an unknown wallet", "manual", UNKNOWN),
        delete(
            "a wallet of a position, whose positions are saved again", "portfolio", eth
        ),
        delete("an invalid id", "manual", "x"),
        delete("no session", "manual", manual.WALLET, session="none"),
    ]


def manual_data_cases():
    def delete_tx(name, database, tx_id, **options):
        return _write("DELETE", f"{TRANSACTIONS_PATH}/{tx_id}")(
            name, database, **options
        )

    def delete_entry(name, database, entry_id, query=None, **options):
        return _write("DELETE", f"{HISTORIC_PATH}/{entry_id}")(
            name, database, query=query, **options
        )

    return [
        delete_tx("one of several, the same day", "manual", manual.tx(1)),
        delete_tx("the last of an entity, the same day", "manual", manual.tx(3)),
        delete_tx("a lending transaction", "manual", manual.tx(14)),
        delete_tx("a later day", "portfolio", str(ledger.tx_id(5))),
        delete_tx(
            "a transaction that is not manual", "portfolio", str(ledger.tx_id(1))
        ),
        delete_tx("an unknown transaction", "manual", UNKNOWN),
        delete_tx("an invalid transaction id", "manual", "x"),
        delete_entry("only the entry", "manual", manual.entry(1)),
        delete_entry(
            "and its settlement",
            "manual",
            manual.entry(1),
            query="tx_deletion=SETTLEMENT",
        ),
        delete_entry(
            "and every transaction",
            "manual",
            manual.entry(1),
            query="tx_deletion=ALL",
        ),
        delete_entry(
            "without transactions",
            "manual",
            manual.entry(2),
            query="tx_deletion=ALL",
        ),
        delete_entry(
            "a later day, with its settlement",
            "portfolio",
            str(ledger.entry_id(3)),
            query="tx_deletion=SETTLEMENT",
        ),
        delete_entry(
            "an entry that is not manual", "portfolio", str(ledger.entry_id(1))
        ),
        delete_entry("an unknown entry", "manual", UNKNOWN),
        delete_entry("the entry, in braces", "manual", "{" + manual.entry(2) + "}"),
        delete_entry("an invalid entry id", "manual", "x", query="tx_deletion=NOPE"),
        delete_entry(
            "an unknown mode", "manual", manual.entry(1), query="tx_deletion=all"
        ),
        delete_entry(
            "locked", "manual", manual.entry(1), session="none", unlocked=False
        ),
    ]


def contribution_cases():
    post = _write("POST", CONTRIBUTIONS_PATH)
    entry = {
        "entity_id": manual.BANK,
        "name": "ETF savings plan",
        "target": "IE00B4L5Y983",
        "target_name": "MSCI World",
        "target_type": "STOCK_ETF",
        "target_subtype": "ETF",
        "amount": 150,
        "currency": "EUR",
        "frequency": "MONTHLY",
        "since": "2026-01-01",
        "until": "2030-12-31",
    }
    minimal = {
        key: value
        for key, value in entry.items()
        if key not in ("target_subtype", "until")
    }
    other = {**minimal, "entity_id": manual.LENDER, "frequency": "QUARTERLY"}
    bank = str(portfolio.MANUAL_BANK)
    return [
        post(
            "two entities, the same day", "manual", {"entries": [entry, other, minimal]}
        ),
        post("none, the same day", "manual", {"entries": []}),
        post(
            "a later day",
            "portfolio",
            {"entries": [{**entry, "entity_id": bank}]},
        ),
        post("none, a later day", "portfolio", {"entries": []}),
        post(
            "an import Python cannot read",
            "contributions",
            {"entries": [{**minimal, "entity_id": contributions.E2}]},
            passed_on=True,
        ),
        post("none, the first import", "empty", {"entries": []}),
        post(
            "an unknown entity",
            "manual",
            {"entries": [{**entry, "entity_id": UNKNOWN}]},
        ),
        post(
            "an upper-case entity id",
            "manual",
            {"entries": [{**entry, "entity_id": manual.BANK.upper()}]},
        ),
        post(
            "an invalid entity id", "manual", {"entries": [{**entry, "entity_id": "x"}]}
        ),
        post("no entries", "manual", {}),
        post(
            "no name",
            "manual",
            {"entries": [{k: v for k, v in entry.items() if k != "name"}]},
        ),
        post(
            "an unknown target type",
            "manual",
            {"entries": [{**entry, "target_type": "BOND"}]},
        ),
        post(
            "an unknown subtype",
            "manual",
            {"entries": [{**entry, "target_subtype": "BOND"}]},
        ),
        post(
            "an empty subtype", "manual", {"entries": [{**entry, "target_subtype": ""}]}
        ),
        post(
            "an unknown frequency",
            "manual",
            {"entries": [{**entry, "frequency": "DAILY"}]},
        ),
        post(
            "a since that is a number", "manual", {"entries": [{**entry, "since": 5}]}
        ),
        post(
            "an invalid since",
            "manual",
            {"entries": [{**entry, "since": "2026-02-30"}]},
        ),
        post(
            "an until that is a number", "manual", {"entries": [{**entry, "until": 5}]}
        ),
        post("a null until", "manual", {"entries": [{**entry, "until": None}]}),
        post("a null amount", "manual", {"entries": [{**entry, "amount": None}]}),
        post(
            "no target name",
            "manual",
            {"entries": [{k: v for k, v in entry.items() if k != "target_name"}]},
        ),
        post(
            "a null target name",
            "manual",
            {"entries": [{**entry, "target_name": None}]},
        ),
        post(
            "a target name that is a number",
            "manual",
            {"entries": [{**entry, "target_name": 5}]},
            passed_on=True,
        ),
        post(
            "a target that is a number",
            "manual",
            {"entries": [{**entry, "target": 5}]},
            passed_on=True,
        ),
        post("entries that are an object", "manual", {"entries": {}}, passed_on=True),
        post("an entry that is a list", "manual", {"entries": [[1]]}, passed_on=True),
        post("a list", "manual", [1], passed_on=True),
        post("no session", "manual", {"entries": []}, session="unknown"),
    ]


def real_estate_cases():
    def delete(name, database, real_estate_id, body=None, **options):
        return _write("DELETE", f"{REAL_ESTATE_PATH}/{real_estate_id}")(
            name, database, body, **options
        )

    rented = household.RE_RENTED
    return [
        delete("a property", "household", rented),
        delete(
            "with its flows",
            "household",
            rented,
            {"remove_related_flows": True},
        ),
        delete(
            "keeping its flows",
            "household",
            rented,
            {"remove_related_flows": False},
        ),
        delete(
            "a property with two flows",
            "flows",
            periodic_flows.REAL_ESTATE,
            {"remove_related_flows": True},
        ),
        delete("an empty list as body", "household", rented, []),
        delete(
            "a photo Python resolves",
            "household",
            household.RE_HOME,
            passed_on=True,
        ),
        delete(
            "a flag pydantic reads",
            "household",
            rented,
            {"remove_related_flows": "yes"},
            passed_on=True,
        ),
        delete("a list", "household", rented, [1], passed_on=True),
        delete("an unknown property", "household", UNKNOWN),
        delete("an invalid id", "household", "x"),
        delete("no session", "household", rented, session="none"),
    ]


def _slice(name, scenarios, cases, **options):
    return Slice(name, scenarios, register, cases, writes=True, **options)


PERIODIC_SLICE = _slice(
    "periodic_flow_writes",
    (EMPTY, periodic_flows.FLOWS, periodic_flows.INVALID, HOUSEHOLD),
    periodic_cases,
)
PENDING_SLICE = _slice(
    "pending_flow_writes",
    (EMPTY, pending_flows.FLOWS, pending_flows.INVALID),
    pending_cases,
)
WALLET_SLICE = _slice(
    "crypto_wallet_writes", (portfolio.PORTFOLIO, MANUAL), wallet_cases
)
MANUAL_DATA_SLICE = _slice(
    "manual_data_writes",
    (portfolio.PORTFOLIO, MANUAL),
    manual_data_cases,
    context={"today": TODAY.isoformat()},
)
CONTRIBUTIONS_SLICE = _slice(
    "contribution_writes",
    (EMPTY, portfolio.PORTFOLIO, MANUAL, contributions.CONTRIBUTIONS),
    contribution_cases,
    context={"today": TODAY.isoformat()},
)
REAL_ESTATE_SLICE = _slice(
    "real_estate_writes",
    (HOUSEHOLD, periodic_flows.FLOWS),
    real_estate_cases,
)
SLICES = [
    PERIODIC_SLICE,
    PENDING_SLICE,
    WALLET_SLICE,
    MANUAL_DATA_SLICE,
    CONTRIBUTIONS_SLICE,
    REAL_ESTATE_SLICE,
]
