# SPDX-License-Identifier: AGPL-3.0-only
"""The first routes Rust writes with (slice P5): the settings, the labels, the
labeling rules with their preview and the relabeling, the labels of a
transaction, and the ignored recurring movements.

Every case runs against a fresh copy of its database, and the fixtures record the
answer and what the request changed in the database (`harness.changes`): the rows
it added and removed per table, with the ids and times a run generates replaced.
Rust must answer the same and leave the same rows; a request Rust passes on to
Python must leave its database unchanged.

The labeling database holds account transactions for the rule-based labeling:
rule matches, a transfer pair that is the only candidate, transfers with two
candidates and with a naive and an aware time (both left to Python), a cash leg of
an investment, locked, linked and paired transactions, and labels of every
origin. The saved settings database holds sections as Python writes them, and as
Python compares equal to them.
"""

import json
from uuid import UUID

from application.use_cases.create_label import CreateLabelImpl
from application.use_cases.create_labeling_rule import CreateLabelingRuleImpl
from application.use_cases.delete_label import DeleteLabelImpl
from application.use_cases.delete_labeling_rule import DeleteLabelingRuleImpl
from application.use_cases.ignore_recurring_movement import IgnoreRecurringMovementImpl
from application.use_cases.preview_labeling_rule import PreviewLabelingRuleImpl
from application.use_cases.relabel_transactions import RelabelTransactionsImpl
from application.use_cases.restore_recurring_movement import (
    RestoreRecurringMovementImpl,
)
from application.use_cases.update_label import UpdateLabelImpl
from application.use_cases.update_labeling_rule import UpdateLabelingRuleImpl
from application.use_cases.update_settings import UpdateSettingsImpl
from application.use_cases.update_transaction_labels import (
    UpdateTransactionLabelsImpl,
)
from infrastructure.controller.routes.create_label import create_label
from infrastructure.controller.routes.create_labeling_rule import create_labeling_rule
from infrastructure.controller.routes.delete_label import delete_label
from infrastructure.controller.routes.delete_labeling_rule import delete_labeling_rule
from infrastructure.controller.routes.ignore_recurring_movement import (
    ignore_recurring_movement,
)
from infrastructure.controller.routes.preview_labeling_rule import (
    preview_labeling_rule,
)
from infrastructure.controller.routes.relabel_transactions import relabel_transactions
from infrastructure.controller.routes.restore_recurring_movement import (
    restore_recurring_movement,
)
from infrastructure.controller.routes.update_label import update_label
from infrastructure.controller.routes.update_labeling_rule import update_labeling_rule
from infrastructure.controller.routes.update_settings import update_settings
from infrastructure.controller.routes.update_transaction_labels import (
    update_transaction_labels,
)
from infrastructure.labeling.transaction_labeler_adapter import (
    TransactionLabelerAdapter,
)
from infrastructure.repository.cashflow.ignored_recurring_movement_repository import (
    IgnoredRecurringMovementRepository,
)
from infrastructure.repository.db.transaction_handler import TransactionHandler
from infrastructure.repository.external_integration.external_integration_repository import (
    ExternalIntegrationRepository,
)
from infrastructure.repository.labeling.label_repository import LabelRepository
from infrastructure.repository.labeling.labeling_rule_repository import (
    LabelingRuleRepository,
)
from infrastructure.repository.labeling.transaction_label_repository import (
    TransactionLabelRepository,
)
from infrastructure.repository.settings.queries import SettingsQueries
from infrastructure.repository.settings.settings_repository import SettingsRepository
from infrastructure.repository.transaction.transaction_repository import (
    TransactionSQLRepository,
)

from db_routes.harness import EMPTY, Scenario, Slice, case
from db_routes.household import HOUSEHOLD, IGNORED
from db_routes.labels import LABELS, LABELS_DB
from db_routes.settings import SETTINGS

SETTINGS_PATH = "/api/v1/settings"
LABELS_PATH = "/api/v1/labels"
RULES_PATH = "/api/v1/labeling/rules"
PREVIEW_PATH = "/api/v1/labeling/rules/preview"
RELABEL_PATH = "/api/v1/labeling/relabel"
IGNORED_PATH = "/api/v1/cashflow/recurring/ignored"

BANK = "e0000000-0000-0000-0000-000000000003"
OTHER = "ce000000-0000-0000-0000-000000000001"
CREATED = "2026-02-01T10:00:00+01:00"


def _id(prefix: str, number: int) -> str:
    return str(UUID(f"{prefix}-0000-4000-8000-{number:012d}"))


def tx(number: int) -> str:
    return _id("7a100000", number)


def rule(number: int) -> str:
    return _id("7b100000", number)


CUSTOM_LABEL = _id("7c100000", 1)
OTHER_LABEL = _id("7c100000", 2)

# Account transactions: number, entity, type, amount, currency, date, name,
# counterparty, iban, and extra columns.
TXS = [
    # A transfer between two banks, each the other's only candidate.
    (
        1,
        BANK,
        "OUTFLOW",
        "-100.00",
        "EUR",
        "2026-03-02T00:00:00",
        "To savings",
        "Me",
        "XX01",
        {},
    ),
    (
        2,
        OTHER,
        "INFLOW",
        "100.00",
        "EUR",
        "2026-03-03T00:00:00",
        "From checking",
        "Me",
        "XX02",
        {},
    ),
    # Rule matches.
    (
        3,
        BANK,
        "OUTFLOW",
        "-42.50",
        "EUR",
        "2026-03-05T10:00:00",
        "REWE Markt 123",
        "REWE",
        None,
        {},
    ),
    (
        4,
        BANK,
        "FEE",
        "-3.00",
        "EUR",
        "2026-03-06T00:00:00",
        "Account fee",
        None,
        None,
        {},
    ),
    (
        5,
        BANK,
        "INTEREST",
        "1.20",
        "EUR",
        "2026-03-07T00:00:00",
        "Interest",
        None,
        None,
        {},
    ),
    # Locked, with a manual label.
    (
        6,
        BANK,
        "OUTFLOW",
        "-55.00",
        "EUR",
        "2026-03-08T00:00:00",
        "Café Ümlaut",
        None,
        None,
        {"labels_locked": True},
    ),
    # The cash leg of a dividend.
    (
        7,
        BANK,
        "INFLOW",
        "250.00",
        "EUR",
        "2026-03-10T00:00:00",
        "Dividend payout",
        None,
        None,
        {},
    ),
    # A label from an AI provider.
    (
        8,
        BANK,
        "OUTFLOW",
        "-20.00",
        "EUR",
        "2026-03-11T00:00:00",
        "Cinema",
        None,
        None,
        {},
    ),
    # A rule label of a rule that no longer matches.
    (
        16,
        BANK,
        "OUTFLOW",
        "-9.99",
        "EUR",
        "2026-03-12T00:00:00",
        "Spotify",
        None,
        None,
        {},
    ),
    # Linked to an investment.
    (
        17,
        BANK,
        "OUTFLOW",
        "-500.00",
        "EUR",
        "2026-03-13T00:00:00",
        "Order",
        None,
        None,
        {"linked_tx": "buy-0"},
    ),
    # The cash leg of a purchase.
    (
        18,
        BANK,
        "OUTFLOW",
        "-1000.00",
        "EUR",
        "2026-03-21T00:00:00",
        "Card payment",
        None,
        None,
        {},
    ),
    # A pair a rule found before.
    (
        14,
        BANK,
        "OUTFLOW",
        "-60.00",
        "EUR",
        "2026-03-15T00:00:00",
        "Pair out",
        None,
        "XX01",
        {},
    ),
    (
        15,
        OTHER,
        "INFLOW",
        "60.00",
        "EUR",
        "2026-03-15T00:00:00",
        "Pair in",
        None,
        "XX02",
        {},
    ),
    # A transfer in dollars.
    (
        20,
        BANK,
        "OUTFLOW",
        "-30.00",
        "USD",
        "2026-03-25T00:00:00",
        "USD out",
        None,
        "XX01",
        {},
    ),
    (
        21,
        OTHER,
        "INFLOW",
        "30.00",
        "USD",
        "2026-03-26T00:00:00",
        "USD in",
        None,
        "XX02",
        {},
    ),
    # An outflow with two candidate inflows, which Python matches by cost.
    (
        9,
        BANK,
        "OUTFLOW",
        "-75.00",
        "EUR",
        "2025-06-02T00:00:00",
        "Ambiguous",
        None,
        "XX01",
        {},
    ),
    (
        10,
        OTHER,
        "INFLOW",
        "75.00",
        "EUR",
        "2025-06-02T00:00:00",
        "Candidate A",
        None,
        "XX02",
        {},
    ),
    (
        11,
        OTHER,
        "INFLOW",
        "75.00",
        "EUR",
        "2025-06-03T00:00:00",
        "Candidate B",
        None,
        "XX03",
        {},
    ),
    # A transfer whose times Python cannot compare.
    (
        12,
        BANK,
        "OUTFLOW",
        "-80.00",
        "EUR",
        "2025-09-03T09:00:00",
        "Naive out",
        None,
        "XX01",
        {},
    ),
    (
        13,
        OTHER,
        "INFLOW",
        "80.00",
        "EUR",
        "2025-09-03T12:00:00+01:00",
        "Aware in",
        None,
        "XX02",
        {},
    ),
]

# Investment transactions: number, type, amount, date, ref, net amount.
INVESTMENTS = [
    (1, "DIVIDEND", "250.00", "2026-03-09T00:00:00", "div-1", "250.00"),
    (2, "BUY", "1000.00", "2026-03-20T00:00:00", "buy-1", "1000.00"),
]

# Own rules: number, name, enabled, conditions, label key (or own label id).
RULES = [
    (
        1,
        "Groceries",
        True,
        [{"text": {"values": ["rewe"], "operator": "CONTAINS", "field": "ANY"}}],
        "groceries",
    ),
    (
        2,
        "Streaming",
        True,
        [{"text": {"values": ["netflix"], "operator": "EQUALS", "field": "NAME"}}],
        "subscriptions",
    ),
    (
        3,
        "Pattern",
        False,
        [{"text": {"values": ["^foo"], "operator": "REGEX", "field": "ANY"}}],
        "leisure",
    ),
    (
        4,
        "Large",
        True,
        [{"types": ["OUTFLOW"], "min_amount": "900", "currency": "EUR"}],
        "housing",
    ),
]


async def _label_id(cursor, key):
    await cursor.execute("SELECT id FROM labels WHERE key = ?", (key,))
    (label_id,) = await cursor.fetchone()
    return label_id


async def fill_labeling(client):
    async with client.tx() as cursor:
        for label_id, name in ((CUSTOM_LABEL, "Custom"), (OTHER_LABEL, "Other")):
            await cursor.execute(
                "INSERT INTO labels (id, key, name, description, color, icon, category, "
                "subcategory, created_at) VALUES (?, NULL, ?, NULL, '#123456', 'tag', "
                "'EXPENSE', 'WANTS', ?)",
                (label_id, name, CREATED),
            )
        for (
            number,
            entity,
            tx_type,
            amount,
            currency,
            when,
            name,
            party,
            iban,
            extra,
        ) in TXS:
            await cursor.execute(
                "INSERT INTO account_transactions (id, ref, name, amount, currency, type, "
                "date, entity_id, is_real, source, created_at, fees, retentions, "
                "counterparty, iban, linked_tx, labels_locked) "
                "VALUES (?, ?, ?, ?, ?, ?, ?, ?, 1, 'REAL', ?, '0', '0', ?, ?, ?, ?)",
                (
                    tx(number),
                    f"ref-{number}",
                    name,
                    amount,
                    currency,
                    tx_type,
                    when,
                    entity,
                    CREATED,
                    party,
                    iban,
                    extra.get("linked_tx"),
                    extra.get("labels_locked", False),
                ),
            )
        for number, tx_type, amount, when, ref, net in INVESTMENTS:
            await cursor.execute(
                "INSERT INTO investment_transactions (id, ref, name, amount, currency, "
                "type, date, entity_id, is_real, created_at, product_type, isin, "
                "net_amount, shares, price, fees, retentions, ticker, source) "
                "VALUES (?, ?, 'ACME', ?, 'EUR', ?, ?, ?, 1, ?, 'STOCK_ETF', "
                "'US0000000001', ?, '10', '25', '0', '0', 'ACME', 'REAL')",
                (
                    _id("7d100000", number),
                    ref,
                    amount,
                    tx_type,
                    when,
                    BANK,
                    CREATED,
                    net,
                ),
            )
        for number, name, enabled, conditions, label in RULES:
            await cursor.execute(
                "INSERT INTO labeling_rules (id, name, enabled, kind, conditions, "
                "created_at, updated_at) VALUES (?, ?, ?, 'MATCH', ?, ?, ?)",
                (rule(number), name, enabled, json.dumps(conditions), CREATED, CREATED),
            )
            await cursor.execute(
                "INSERT INTO labeling_rule_labels (rule_id, label_id) VALUES (?, ?)",
                (rule(number), await _label_id(cursor, label)),
            )
        transfer_rule_sql = (
            "SELECT rl.rule_id FROM labeling_rule_labels rl JOIN labels l "
            "ON l.id = rl.label_id WHERE l.key = 'internal_transfer'"
        )
        await cursor.execute(transfer_rule_sql)
        (transfer_rule,) = await cursor.fetchone()
        internal = await _label_id(cursor, "internal_transfer")
        labels = [
            (tx(6), CUSTOM_LABEL, "MANUAL", None, None, None),
            (tx(8), OTHER_LABEL, "EXTERNAL", None, "openai:gpt", "0.9"),
            (
                tx(16),
                await _label_id(cursor, "subscriptions"),
                "RULE",
                rule(2),
                None,
                None,
            ),
            (tx(14), internal, "RULE", transfer_rule, None, None),
            (tx(15), internal, "RULE", transfer_rule, None, None),
        ]
        for tx_id, label_id, origin, rule_id, provider, confidence in labels:
            await cursor.execute(
                "INSERT INTO account_transaction_labels (tx_id, label_id, origin, "
                "rule_id, provider, confidence, created_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
                (tx_id, label_id, origin, rule_id, provider, confidence, CREATED),
            )
        for one, other in ((14, 15), (15, 14)):
            await cursor.execute(
                "INSERT INTO account_transfer_pairs (tx_id, paired_tx_id, rule_id, "
                "created_at) VALUES (?, ?, ?, ?)",
                (tx(one), tx(other), transfer_rule, CREATED),
            )


OWN_LABELS = {CUSTOM_LABEL, OTHER_LABEL}
OWN_RULES = {rule(number) for number, *_ in RULES}


def normalize_labeling(connection, table, columns, rows):
    """The labels and rules the migrations seed get new ids and times in every
    database; they are named by their key, or by the label they give."""
    keys = {
        row[0]: f"label {row[1]}"
        for row in connection.execute("SELECT id, key FROM labels")
        if row[0] not in OWN_LABELS
    }
    seeded_rules = {
        row[0]: f"rule of {keys.get(row[1], row[1])}"
        for row in connection.execute(
            "SELECT rule_id, label_id FROM labeling_rule_labels"
        )
        if row[0] not in OWN_RULES
    }
    names = {**keys, **seeded_rules}
    for row in rows:
        for index, column in enumerate(columns):
            if row[index] in names:
                row[index] = names[row[index]]
            elif (
                column in ("created_at", "updated_at")
                and table
                in (
                    "labels",
                    "labeling_rules",
                )
                and isinstance(row[index], str)
                and row[index] != CREATED
            ):
                row[index] = "<seeded>"
    return rows


LABELING = Scenario(
    "labeling",
    fill_labeling,
    {
        "labels": (),
        "labeling_rules": (),
        "labeling_rule_labels": (),
        "account_transactions": (),
        "account_transaction_labels": (),
        "account_transfer_pairs": (),
        "investment_transactions": (),
    },
    normalize_labeling,
)

# Sections as Python's writer stores them, the labeling one with values Python
# compares equal to the defaults (1 for True, 20.0 for 20).
SAVED_ROWS = [
    (
        "general",
        json.dumps(
            {
                "defaultCurrency": "USD",
                "defaultCommodityWeightUnit": "GRAM",
                "editMode": "QUICK",
            }
        ),
    ),
    (
        "labeling",
        json.dumps(
            {
                "external": {
                    "enabled": 0,
                    "providers": [],
                    "autoRun": 1,
                    "minConfidence": 70.0,
                    "maxPerRun": 400,
                    "examples": {
                        "enabled": False,
                        "count": 20,
                        "origins": ["MANUAL", "RULE"],
                    },
                    "instructions": None,
                }
            }
        ),
    ),
]


async def fill_saved(client):
    async with client.tx() as cursor:
        for key, value in SAVED_ROWS:
            await cursor.execute(SettingsQueries.UPSERT, (key, value, CREATED))


SETTINGS_SAVED = Scenario("settings_saved", fill_saved, {"settings": ()})


def register(app, client):
    labels = LabelRepository(client)
    rules = LabelingRuleRepository(client)
    tx_labels = TransactionLabelRepository(client)
    transactions = TransactionSQLRepository(client)
    settings = SettingsRepository(client)
    handler = TransactionHandler(client)
    ignored = IgnoredRecurringMovementRepository(client)
    labeler = TransactionLabelerAdapter(
        transaction_port=transactions,
        transaction_label_port=tx_labels,
        labeling_rule_port=rules,
        label_port=labels,
        config_port=settings,
        external_integration_port=ExternalIntegrationRepository(client),
        providers={},
        transaction_handler_port=handler,
    )
    update_settings_uc = UpdateSettingsImpl(settings)
    create_label_uc = CreateLabelImpl(labels)
    update_label_uc = UpdateLabelImpl(labels)
    delete_label_uc = DeleteLabelImpl(labels, rules, handler)
    create_rule_uc = CreateLabelingRuleImpl(rules, labels, labeler, handler)
    update_rule_uc = UpdateLabelingRuleImpl(rules, labels, tx_labels, labeler, handler)
    delete_rule_uc = DeleteLabelingRuleImpl(rules, tx_labels, handler)
    preview_uc = PreviewLabelingRuleImpl(transactions)
    relabel_uc = RelabelTransactionsImpl(transactions, tx_labels, labeler, handler)
    tx_labels_uc = UpdateTransactionLabelsImpl(
        transactions, tx_labels, labels, labeler, handler
    )
    ignore_uc = IgnoreRecurringMovementImpl(ignored)
    restore_uc = RestoreRecurringMovementImpl(ignored)

    @app.route(SETTINGS_PATH, methods=["POST"])
    async def update_settings_route():
        return await update_settings(update_settings_uc)

    @app.route(LABELS_PATH, methods=["POST"])
    async def create_label_route():
        return await create_label(create_label_uc)

    @app.route(f"{LABELS_PATH}/<label_id>", methods=["PUT"])
    async def update_label_route(label_id):
        return await update_label(update_label_uc, label_id)

    @app.route(f"{LABELS_PATH}/<label_id>", methods=["DELETE"])
    async def delete_label_route(label_id):
        return await delete_label(delete_label_uc, label_id)

    @app.route(RULES_PATH, methods=["POST"])
    async def create_rule_route():
        return await create_labeling_rule(create_rule_uc)

    @app.route(PREVIEW_PATH, methods=["POST"])
    async def preview_route():
        return await preview_labeling_rule(preview_uc)

    @app.route(f"{RULES_PATH}/<rule_id>", methods=["PUT"])
    async def update_rule_route(rule_id):
        return await update_labeling_rule(update_rule_uc, rule_id)

    @app.route(f"{RULES_PATH}/<rule_id>", methods=["DELETE"])
    async def delete_rule_route(rule_id):
        return await delete_labeling_rule(delete_rule_uc, rule_id)

    @app.route(RELABEL_PATH, methods=["POST"])
    async def relabel_route():
        return await relabel_transactions(relabel_uc)

    @app.route("/api/v1/transactions/<tx_id>/labels", methods=["PUT"])
    async def tx_labels_route(tx_id):
        return await update_transaction_labels(tx_labels_uc, tx_id)

    @app.route(IGNORED_PATH, methods=["POST"])
    async def ignore_route():
        return await ignore_recurring_movement(ignore_uc)

    @app.route(f"{IGNORED_PATH}/<ignored_id>", methods=["DELETE"])
    async def restore_route(ignored_id):
        return await restore_recurring_movement(restore_uc, ignored_id)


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


def settings_cases():
    post = _write("POST", SETTINGS_PATH)
    return [
        post("a new section", "empty", {"general": {"defaultCurrency": "USD"}}),
        post(
            "every section, lastUpdate and version ignored",
            "empty",
            {
                "lastUpdate": "x",
                "version": 1,
                "general": {"defaultCurrency": "CHF", "editMode": "DRAFT"},
                "data": {"autoRefresh": {"mode": "OFF", "entities": [{"id": "e1"}]}},
                "importing": {
                    "ai": {
                        "providers": [{"provider": " openai ", "model": "gpt-5 "}],
                        "instructions": 'Café ☕ 😀 "q"\n',
                    }
                },
                "assets": {
                    "crypto": {"stablecoins": ["USDT"], "hideUnknownTokens": "yes"},
                    "accounts": {
                        "exclusions": [{"type": "IBAN", "value": "de89 3704 0044"}]
                    },
                },
                "labeling": {
                    "external": {"minConfidence": "80", "examples": {"count": 5.0}}
                },
                "ai": {"providers": []},
            },
        ),
        post(
            "unchanged sections write nothing",
            "settings_saved",
            {"general": {"defaultCurrency": "USD"}, "labeling": {}},
        ),
        post(
            "one changed section of two",
            "settings_saved",
            {"general": {"defaultCurrency": "EUR"}, "labeling": {}},
        ),
        post(
            "sections over unusual stored values",
            "settings",
            {"general": {}, "data": {}, "labeling": {}},
        ),
        post(
            "a section stored as text JSON does not read",
            "settings",
            {"assets": {"crypto": {}}},
            passed_on=True,
        ),
        post("a null section only", "empty", {"general": None}),
        post("no section", "empty", {}),
        post("unknown sections", "empty", {"zeta": 1, "alpha": 2, "general": {}}),
        post("a list", "empty", [1]),
        post(
            "a value pydantic rejects",
            "empty",
            {"general": {"editMode": "SLOW"}},
            passed_on=True,
        ),
        post(
            "duplicate providers",
            "empty",
            {
                "ai": {
                    "providers": [
                        {"provider": "a", "model": "m"},
                        {"provider": "a", "model": "m"},
                    ]
                }
            },
            passed_on=True,
        ),
        case(
            "not JSON",
            "empty",
            SETTINGS_PATH,
            method="POST",
            raw_body="{",
            content_type="application/json",
            compare="forwarded",
            passed_on=True,
        ),
        case(
            "no JSON content type",
            "empty",
            SETTINGS_PATH,
            method="POST",
            raw_body='{"general": {}}',
            content_type="text/plain",
            compare="full",
        ),
        post("no session", "empty", {"general": {}}, session="none"),
        post("an unknown session", "empty", {"general": {}}, session="unknown"),
        post("locked", "empty", {"general": {}}, session="none", unlocked=False),
    ]


ZOO = LABELS[0][0]


def label_cases():
    create = _write("POST", LABELS_PATH)

    def put(name, database, label_id, body=None, **options):
        return _write("PUT", f"{LABELS_PATH}/{label_id}")(
            name, database, body, **options
        )

    def delete(name, database, label_id, **options):
        return _write("DELETE", f"{LABELS_PATH}/{label_id}")(name, database, **options)

    return [
        create(
            "a label",
            "empty",
            {
                "name": "  Travel fund  ",
                "color": "#abcdef",
                "icon": "plane",
                "description": "Holidays",
            },
        ),
        create("an income label", "empty", {"name": "Gifts", "category": "INCOME"}),
        create(
            "a subcategory",
            "empty",
            {"name": "Fun", "category": "EXPENSE", "subcategory": "WANTS"},
        ),
        create("a falsy category", "empty", {"name": "Default", "category": ""}),
        create(
            "a subcategory the category does not allow",
            "empty",
            {"name": "x", "category": "INCOME", "subcategory": "NEED"},
        ),
        create("no name", "empty", {"color": "#000000"}),
        create("a blank name", "empty", {"name": "   "}),
        create("a long name", "empty", {"name": "n" * 65}),
        create("a long description", "empty", {"name": "n", "description": "d" * 301}),
        create("an unknown category", "empty", {"name": "x", "category": "bogus"}),
        create("a null subcategory", "empty", {"name": "x", "subcategory": None}),
        create("a list", "empty", [1]),
        create("a name that is a number", "empty", {"name": 5}, passed_on=True),
        case(
            "no JSON content type",
            "empty",
            LABELS_PATH,
            method="POST",
            raw_body="{}",
            content_type="text/plain",
            compare="full",
        ),
        put("rename", "labels", ZOO, {"name": "Zoo 2"}),
        put("an id in upper case", "labels", ZOO.upper(), {"name": "Upper"}),
        put(
            "a new category without subcategory",
            "labels",
            ZOO,
            {"name": "Zoo", "category": "INCOME"},
        ),
        put(
            "an explicit subcategory",
            "labels",
            ZOO,
            {"name": "Zoo", "subcategory": "NEED"},
        ),
        put(
            "a seeded label keeps its key",
            "labeling",
            "<<label:groceries>>",
            {"description": "Food"},
        ),
        put(
            "the protected label",
            "labeling",
            "<<label:internal_transfer>>",
            {"name": "x"},
        ),
        put(
            "an unknown label",
            "labeling",
            "00000000-0000-4000-8000-000000000000",
            {"name": "x"},
        ),
        put("an invalid id", "labeling", "nope", {"name": "x"}),
        put("an invalid body", "labeling", CUSTOM_LABEL, [1]),
        delete("an own label", "labeling", CUSTOM_LABEL),
        delete("a label a rule gives", "labeling", "<<label:groceries>>"),
        delete("a label of the labels database", "labels", ZOO),
        delete("the protected label", "labeling", "<<label:internal_transfer>>"),
        delete("an unknown label", "labeling", "00000000-0000-4000-8000-000000000000"),
        delete("an invalid id", "labeling", "x"),
        delete("no session", "labeling", CUSTOM_LABEL, session="none"),
    ]


def _text(values, operator="CONTAINS", field="ANY"):
    return {"text": {"values": values, "operator": operator, "field": field}}


def rule_cases():
    create = _write("POST", RULES_PATH)
    preview = _write("POST", PREVIEW_PATH)
    relabel = _write("POST", RELABEL_PATH)

    def put(name, database, rule_id, body=None, **options):
        return _write("PUT", f"{RULES_PATH}/{rule_id}")(name, database, body, **options)

    def delete(name, database, rule_id, **options):
        return _write("DELETE", f"{RULES_PATH}/{rule_id}")(name, database, **options)

    labels = [CUSTOM_LABEL]
    return [
        create(
            "a rule",
            "labeling",
            {
                "name": " Cinema ",
                "conditions": [_text(["cinema", " Cinema ", "kino"])],
                "labels": labels + labels,
            },
        ),
        create(
            "applied to the existing transactions",
            "labeling",
            {
                "conditions": [_text(["rewe", "café"])],
                "labels": [OTHER_LABEL],
                "apply_to_existing": True,
            },
        ),
        create(
            "every condition",
            "labeling",
            {
                "conditions": [
                    {
                        "types": ["OUTFLOW", "FEE"],
                        "min_amount": "10.5",
                        "max_amount": 2000,
                        "currency": " eur ",
                        "from_date": "2026-01-01T10:00:00",
                        "to_date": "2026-12-31",
                        "day_from": 25,
                        "day_to": 5,
                        "entities": [BANK, BANK.upper()],
                        "ibans": ["xx01 ", "XX01", ""],
                        "text": {
                            "values": ["Order"],
                            "field": "NAME",
                            "operator": "STARTS_WITH",
                        },
                    },
                    {"min_amount": 0.5},
                ],
                "labels": labels,
                "enabled": 0,
                "apply_to_existing": True,
            },
        ),
        create(
            "an amount with trailing zeros",
            "labeling",
            {"conditions": [{"min_amount": "10.50"}], "labels": labels},
        ),
        create(
            "a regular expression",
            "labeling",
            {"conditions": [_text(["^a"], "REGEX")], "labels": labels},
            passed_on=True,
        ),
        create(
            "a transfer rule applied",
            "labeling",
            {
                "kind": "TRANSFER",
                "conditions": [{"currency": "usd", "max_days": 2}],
                "labels": [OTHER_LABEL],
                "apply_to_existing": True,
            },
        ),
        create(
            "a transfer rule with ambiguous transfers",
            "labeling",
            {
                "kind": "TRANSFER",
                "conditions": [{}],
                "labels": [OTHER_LABEL],
                "apply_to_existing": True,
            },
            passed_on=True,
        ),
        create(
            "a disabled transfer rule applied",
            "labeling",
            {
                "kind": "TRANSFER",
                "enabled": False,
                "conditions": [{}],
                "labels": [OTHER_LABEL],
                "apply_to_existing": True,
            },
        ),
        create("no label", "labeling", {"conditions": [{"currency": "EUR"}]}),
        create(
            "an unknown label",
            "labeling",
            {
                "conditions": [{"currency": "EUR"}],
                "labels": ["00000000-0000-4000-8000-000000000000"],
            },
        ),
        create(
            "an invalid label id",
            "labeling",
            {"conditions": [{"currency": "EUR"}], "labels": ["x"]},
        ),
        create(
            "labels that are not a list",
            "labeling",
            {"conditions": [{"currency": "EUR"}], "labels": "x"},
        ),
        create("no conditions", "labeling", {"conditions": [], "labels": labels}),
        create(
            "a group that is not an object",
            "labeling",
            {"conditions": [1], "labels": labels},
        ),
        create("an empty group", "labeling", {"conditions": [{}], "labels": labels}),
        create(
            "max days in a match rule",
            "labeling",
            {"conditions": [{"currency": "EUR", "max_days": 2}], "labels": labels},
        ),
        create(
            "an unsupported type",
            "labeling",
            {"conditions": [{"types": ["BUY"]}], "labels": labels},
        ),
        create(
            "an unknown type",
            "labeling",
            {"conditions": [{"types": ["NOPE"]}], "labels": labels},
        ),
        create(
            "reversed dates",
            "labeling",
            {
                "conditions": [{"from_date": "2026-02-01", "to_date": "2026-01-01"}],
                "labels": labels,
            },
        ),
        create(
            "an invalid date",
            "labeling",
            {"conditions": [{"from_date": "2026-02-30"}], "labels": labels},
        ),
        create(
            "a day beyond the month",
            "labeling",
            {"conditions": [{"day_from": 32}], "labels": labels},
        ),
        create(
            "an empty text value",
            "labeling",
            {"conditions": [_text(["a", " "])], "labels": labels},
        ),
        create(
            "text values that are not strings",
            "labeling",
            {"conditions": [_text(["a", 1])], "labels": labels},
        ),
        create(
            "too many text values",
            "labeling",
            {"conditions": [_text([f"v{n}" for n in range(21)])], "labels": labels},
        ),
        create(
            "an unknown operator",
            "labeling",
            {"conditions": [_text(["a"], "LIKE")], "labels": labels},
        ),
        create(
            "too many groups",
            "labeling",
            {"conditions": [{"currency": "EUR"}] * 6, "labels": labels},
        ),
        create(
            "a negative amount",
            "labeling",
            {"conditions": [{"min_amount": -1}], "labels": labels},
        ),
        create(
            "minimum above maximum",
            "labeling",
            {"conditions": [{"min_amount": 5, "max_amount": 1}], "labels": labels},
        ),
        create(
            "an invalid IBAN",
            "labeling",
            {"conditions": [{"ibans": ["DE-89"]}], "labels": labels},
        ),
        create(
            "a transfer rule with a text",
            "labeling",
            {"kind": "TRANSFER", "conditions": [_text(["a"])], "labels": labels},
        ),
        create(
            "a transfer rule with two groups",
            "labeling",
            {"kind": "TRANSFER", "conditions": [{}, {}], "labels": labels},
        ),
        create(
            "a transfer rule with too many days",
            "labeling",
            {"kind": "TRANSFER", "conditions": [{"max_days": 32}], "labels": labels},
        ),
        create(
            "an unknown kind",
            "labeling",
            {"kind": "OTHER", "conditions": [{}], "labels": labels},
        ),
        create("a list", "labeling", [1]),
        put(
            "change a rule",
            "labeling",
            rule(1),
            {
                "name": "Food",
                "conditions": [_text(["markt"])],
                "labels": [CUSTOM_LABEL, OTHER_LABEL],
            },
        ),
        put(
            "change and apply",
            "labeling",
            rule(1),
            {
                "conditions": [_text(["rewe"])],
                "labels": [OTHER_LABEL],
                "apply_to_existing": True,
            },
        ),
        put(
            "the kind stays",
            "labeling",
            rule(4),
            {
                "kind": "TRANSFER",
                "conditions": [{"min_amount": 950}],
                "labels": [CUSTOM_LABEL],
                "enabled": False,
            },
        ),
        put(
            "the seeded transfer rule",
            "labeling",
            "<<rule-of:internal_transfer>>",
            {
                "conditions": [{"max_days": 1}],
                "labels": ["<<label:internal_transfer>>"],
                "apply_to_existing": True,
            },
            passed_on=True,
        ),
        put(
            "an unknown rule",
            "labeling",
            "00000000-0000-4000-8000-000000000000",
            {"conditions": [{}], "labels": labels},
        ),
        put("an invalid id", "labeling", "x", {"conditions": [{}], "labels": labels}),
        delete("a rule and its labels", "labeling", rule(2)),
        delete("an unknown rule", "labeling", "00000000-0000-4000-8000-000000000000"),
        delete("an invalid id", "labeling", "x"),
        preview("a preview", "labeling", {"conditions": [_text(["e"])], "limit": 2}),
        preview(
            "every match",
            "labeling",
            {
                "conditions": [
                    {"types": ["OUTFLOW"]},
                    {"types": ["INFLOW"], "min_amount": 100},
                ],
                "limit": 100,
            },
        ),
        preview(
            "no samples", "labeling", {"conditions": [{"currency": "usd"}], "limit": -1}
        ),
        preview("the default limit", "labeling", {"conditions": [{"currency": "EUR"}]}),
        preview(
            "a limit that is a string",
            "labeling",
            {"conditions": [{"currency": "EUR"}], "limit": "5"},
            passed_on=True,
        ),
        preview("preview: invalid conditions", "labeling", {"conditions": [{}]}),
        preview("preview: no conditions", "labeling", {}),
        preview(
            "preview: a regular expression",
            "labeling",
            {"conditions": [_text(["^R"], "REGEX")]},
            passed_on=True,
        ),
        preview(
            "transactions Python reads with coercions",
            "labels",
            {"conditions": [{"currency": "EUR"}]},
            passed_on=True,
        ),
        preview("preview: a list", "labeling", [1]),
        case(
            "no JSON content type",
            "labeling",
            PREVIEW_PATH,
            method="POST",
            raw_body="{}",
            content_type="text/plain",
            compare="full",
        ),
        relabel("a dry run", "labeling", {"dry_run": True, "from_date": "2026-01-01"}),
        relabel(
            "March", "labeling", {"from_date": "2026-03-01", "to_date": "2026-03-31"}
        ),
        relabel(
            "March, manual labels too",
            "labeling",
            {
                "from_date": "2026-03-01",
                "to_date": "2026-03-31",
                "origins": ["MANUAL", "RULE"],
            },
        ),
        relabel(
            "unlabeled only",
            "labeling",
            {"from_date": "2026-03-01", "unlabeled_only": True},
        ),
        relabel(
            "with labels",
            "labeling",
            {
                "from_date": "2026-03-01",
                "with_labels": [OTHER_LABEL],
                "entities": [BANK],
            },
        ),
        relabel(
            "without labels",
            "labeling",
            {"from_date": "2026-03-01", "without_labels": [OTHER_LABEL]},
        ),
        relabel("nothing selected", "labeling", {"to_date": "2020-01-01"}),
        relabel(
            "everything, with ambiguous transfers", "labeling", None, passed_on=True
        ),
        relabel(
            "times Python cannot compare",
            "labeling",
            {"from_date": "2025-09-01", "to_date": "2025-09-30"},
            passed_on=True,
        ),
        relabel(
            "the external labeling",
            "labeling",
            {"include_external": True, "from_date": "2026-03-01"},
            passed_on=True,
        ),
        relabel(
            "relabel: reversed dates",
            "labeling",
            {"from_date": "2026-03-02", "to_date": "2026-03-01"},
        ),
        relabel("an unknown origin", "labeling", {"origins": ["AI"]}),
        relabel("relabel: a list", "labeling", [1]),
        relabel("relabel: no session", "labeling", {}, session="unknown"),
    ]


def tx_label_cases():
    def put(name, database, tx_id, body=None, **options):
        return _write("PUT", f"/api/v1/transactions/{tx_id}/labels")(
            name, database, body, **options
        )

    return [
        put(
            "manual labels, locked",
            "labeling",
            tx(3),
            {"labels": [CUSTOM_LABEL, CUSTOM_LABEL]},
        ),
        put(
            "manual labels, unlocked",
            "labeling",
            tx(3),
            {"labels": [CUSTOM_LABEL], "locked": False},
        ),
        put("no labels, unlocked", "labeling", tx(16), {"locked": False}),
        put(
            "a locked transaction unlocked",
            "labeling",
            tx(6),
            {"labels": [], "locked": False},
        ),
        put(
            "unlink",
            "labeling",
            tx(17),
            {"labels": [], "locked": False, "unlink": True},
        ),
        put(
            "unpair",
            "labeling",
            tx(14),
            {"labels": [OTHER_LABEL], "locked": False, "unpair": True},
        ),
        put("the cash leg found again", "labeling", tx(7), {"locked": False}),
        put("an external label replaced", "labeling", tx(8), {"locked": 0}),
        put(
            "an ambiguous transfer",
            "labeling",
            tx(9),
            {"locked": False},
            passed_on=True,
        ),
        put(
            "an unknown transaction",
            "labeling",
            "00000000-0000-4000-8000-000000000000",
            {"labels": []},
        ),
        put(
            "an investment transaction", "labeling", _id("7d100000", 1), {"labels": []}
        ),
        put(
            "an unknown label",
            "labeling",
            tx(3),
            {"labels": ["00000000-0000-4000-8000-000000000000"]},
        ),
        put("an invalid label id", "labeling", tx(3), {"labels": ["x"]}),
        put("labels that are not a list", "labeling", tx(3), {"labels": {"a": 1}}),
        put("an invalid transaction id", "labeling", "x", {"labels": []}),
        put("a list", "labeling", tx(3), [1]),
        case(
            "no JSON content type",
            "labeling",
            f"/api/v1/transactions/{tx(3)}/labels",
            method="PUT",
            raw_body="{}",
            content_type="text/plain",
            compare="full",
        ),
        put(
            "locked", "labeling", tx(3), {"labels": []}, session="none", unlocked=False
        ),
    ]


def recurring_cases():
    post = _write("POST", IGNORED_PATH)

    def delete(name, database, ignored_id, **options):
        return _write("DELETE", f"{IGNORED_PATH}/{ignored_id}")(
            name, database, **options
        )

    movement = {
        "key": " netflix ",
        "type": "OUTFLOW",
        "currency": " eur ",
        "amount": "12.99",
    }
    return [
        post("an ignored movement", "household", movement),
        post("a float amount", "empty", {**movement, "amount": 12.5}),
        post(
            "an integer amount", "empty", {**movement, "amount": 10, "type": "INFLOW"}
        ),
        post(
            "an amount with trailing zeros",
            "empty",
            {**movement, "amount": "12.50"},
        ),
        post(
            "an amount Decimal reads",
            "empty",
            {**movement, "amount": "abc"},
            passed_on=True,
        ),
        post("a zero amount", "empty", {**movement, "amount": "0"}),
        post("a negative amount", "empty", {**movement, "amount": -1}),
        post("a null amount", "empty", {**movement, "amount": None}),
        post("no amount", "empty", {"key": "k", "type": "OUTFLOW", "currency": "EUR"}),
        post("no type", "empty", {"key": "k", "currency": "EUR", "amount": 1}),
        post("an unknown type", "empty", {**movement, "type": "NOPE"}),
        post("an unsupported type", "empty", {**movement, "type": "FEE"}),
        post("no key", "empty", {**movement, "key": "  "}),
        post("a key that is a number", "empty", {**movement, "key": 5}),
        post("a list", "empty", [1]),
        case(
            "no JSON content type",
            "empty",
            IGNORED_PATH,
            method="POST",
            raw_body="{}",
            content_type="text/plain",
            compare="full",
        ),
        delete("an ignored movement", "household", str(IGNORED[0][0])),
        delete("an unknown one", "household", "00000000-0000-4000-8000-000000000000"),
        delete("an invalid id", "household", "x"),
        post("no session", "empty", movement, session="none"),
    ]


def _slice(name, scenarios, cases):
    return Slice(name, scenarios, register, cases, writes=True)


SETTINGS_SLICE = _slice(
    "settings_writes", (EMPTY, SETTINGS, SETTINGS_SAVED), settings_cases
)
LABELS_SLICE = _slice("label_writes", (EMPTY, LABELS_DB, LABELING), label_cases)
RULES_SLICE = _slice("labeling_rule_writes", (LABELS_DB, LABELING), rule_cases)
TX_LABELS_SLICE = _slice("transaction_label_writes", (LABELING,), tx_label_cases)
RECURRING_SLICE = _slice(
    "ignored_recurring_writes", (EMPTY, HOUSEHOLD), recurring_cases
)
SLICES = [SETTINGS_SLICE, LABELS_SLICE, RULES_SLICE, TX_LABELS_SLICE, RECURRING_SLICE]
