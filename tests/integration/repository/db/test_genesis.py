import json
import sqlite3
from unittest.mock import AsyncMock, MagicMock
from uuid import uuid4

import pytest
import pytest_asyncio

from application.use_cases.change_user_password import ChangeUserPasswordImpl
from domain.data_init import DatasourceInitParams, MigrationAheadOfTime
from domain.native_entities import NATIVE_ENTITIES
from domain.user import User
from domain.user_login import ChangePasswordRequest
from infrastructure.repository.db.client import DBClient
from infrastructure.repository.db.manager import DBManager
from infrastructure.repository.db.upgrader import DatabaseUpgrader
from infrastructure.repository.db.version_registry import versions
from infrastructure.repository.settings.settings_repository import SettingsRepository
from tests.settings_samples import (
    assert_same_settings,
    default_settings,
    labeling_settings,
)

GENESIS = "ferrofolio:0_genesis"

TABLES = {
    "account_positions",
    "account_transaction_labels",
    "account_transactions",
    "account_transfer_pairs",
    "card_positions",
    "commodity_positions",
    "credit_positions",
    "crowdlending_positions",
    "crypto_assets",
    "crypto_currency_initial_investments",
    "crypto_currency_positions",
    "crypto_wallet_addresses",
    "crypto_wallets",
    "deposit_positions",
    "derivative_positions",
    "entities",
    "entity_accounts",
    "entity_credentials",
    "entity_sessions",
    "external_entities",
    "external_integrations",
    "factoring_positions",
    "fetch_pointers",
    "fund_portfolios",
    "fund_positions",
    "global_positions",
    "hd_addresses",
    "hd_wallet",
    "ignored_recurring_movements",
    "instrument_no_result",
    "instrument_price_gap",
    "instrument_price_history",
    "instrument_split_cache",
    "instrument_split_checked",
    "instrument_symbol_map",
    "investment_historic",
    "investment_historic_txs",
    "investment_transactions",
    "labeling_rule_labels",
    "labeling_rules",
    "labels",
    "last_fetches",
    "loan_positions",
    "manual_position_data",
    "mcp_config",
    "migrations",
    "networth_timeline_meta",
    "networth_timeline_points",
    "pending_flows",
    "periodic_contributions",
    "periodic_flows",
    "real_estate",
    "real_estate_cf_positions",
    "real_estate_flows",
    "settings",
    "stock_positions",
    "sys_config",
    "templates",
    "tracked_updates",
    "virtual_data_imports",
}

INTEGRATIONS = {
    "CHATGPT": ("ChatGPT", "AI_PROVIDER"),
    "CLAUDE_AGENT": ("Claude Agent", "AI_PROVIDER"),
    "ENABLE_BANKING": ("Enable Banking", "ENTITY_PROVIDER"),
    "ETHERSCAN": ("Etherscan", "CRYPTO_PROVIDER"),
    "ETHPLORER": ("Ethplorer", "CRYPTO_PROVIDER"),
    "GOCARDLESS": ("GoCardless", "ENTITY_PROVIDER"),
    "LOCAL_MODELS": ("Local models", "AI_PROVIDER"),
    "OPENAI": ("OpenAI", "AI_PROVIDER"),
    "OPENAI_COMPATIBLE": ("Custom AI", "AI_PROVIDER"),
    "OPENROUTER": ("OpenRouter", "AI_PROVIDER"),
    "ZERION": ("Zerion", "CRYPTO_PROVIDER"),
}

PASSWORD = "securePass123"
NEW_PASSWORD = "newPass456!"


@pytest_asyncio.fixture
async def conn():
    connection = sqlite3.connect(":memory:")
    connection.row_factory = sqlite3.Row
    connection.execute("PRAGMA foreign_keys = ON")
    await DatabaseUpgrader(DBClient(connection), versions).upgrade()
    yield connection
    connection.close()


def _rows(conn, sql):
    return [tuple(row) for row in conn.execute(sql)]


class TestGenesisSchema:
    def test_genesis_is_the_only_migration(self):
        assert [v.name for v in versions] == [GENESIS]

    @pytest.mark.asyncio
    async def test_creates_every_table(self, conn):
        tables = {
            row[0]
            for row in conn.execute(
                "SELECT name FROM sqlite_master WHERE type = 'table'"
            )
        }
        assert tables == TABLES

    @pytest.mark.asyncio
    async def test_records_the_genesis_version(self, conn):
        assert _rows(conn, "SELECT version, name FROM migrations") == [(0, GENESIS)]

    @pytest.mark.asyncio
    async def test_schema_is_consistent(self, conn):
        assert _rows(conn, "PRAGMA integrity_check") == [("ok",)]
        assert _rows(conn, "PRAGMA foreign_key_check") == []

    @pytest.mark.asyncio
    async def test_upgrading_again_changes_nothing(self, conn):
        await DatabaseUpgrader(DBClient(conn), versions).upgrade()

        assert _rows(conn, "SELECT version, name FROM migrations") == [(0, GENESIS)]
        assert _rows(conn, "SELECT COUNT(*) FROM labels") == [(26,)]

    @pytest.mark.asyncio
    async def test_rejects_a_database_with_unknown_migrations(self):
        connection = sqlite3.connect(":memory:")
        client = DBClient(connection)
        connection.execute(
            "CREATE TABLE migrations (version INTEGER PRIMARY KEY, "
            "applied_at TIMESTAMP NOT NULL, name TEXT NOT NULL)"
        )
        connection.execute(
            "INSERT INTO migrations VALUES (0, '2025-01-01T00:00:00', 'v0 Genesis')"
        )
        connection.commit()

        with pytest.raises(MigrationAheadOfTime):
            await DatabaseUpgrader(client, versions).upgrade()
        connection.close()


class TestGenesisSeed:
    @pytest.mark.asyncio
    async def test_seeds_the_native_entities(self, conn):
        rows = _rows(conn, "SELECT id, name, type, origin, natural_id FROM entities")

        assert sorted(rows) == sorted(
            (str(e.id), e.name, e.type.value, e.origin.value, None)
            for e in NATIVE_ENTITIES
        )

    @pytest.mark.asyncio
    async def test_seeds_the_integrations_switched_off(self, conn):
        rows = _rows(
            conn, "SELECT id, name, type, status, payload FROM external_integrations"
        )

        assert {row[0]: row[1:3] for row in rows} == INTEGRATIONS
        assert {row[3] for row in rows} == {"OFF"}
        assert {row[4] for row in rows} == {None}

    @pytest.mark.asyncio
    async def test_seeds_the_crypto_assets(self, conn):
        rows = _rows(
            conn, "SELECT id, symbol, icon_urls, external_ids FROM crypto_assets"
        )
        by_symbol = {row[1]: row for row in rows}

        assert set(by_symbol) == {
            "BTC",
            "ETH",
            "LTC",
            "TRX",
            "BNB",
            "USDT",
            "USDC",
            "BNFCR",
        }
        assert by_symbol["BNFCR"][0] == "bfc00000-0000-0000-0000-000000000001"
        assert json.loads(by_symbol["BTC"][3]) == {"COINGECKO": "bitcoin"}
        assert all(json.loads(row[2]) for row in rows)

    @pytest.mark.asyncio
    async def test_seeds_the_base_labels(self, conn):
        rows = _rows(conn, "SELECT key, category, subcategory FROM labels")
        by_key = {row[0]: row[1:] for row in rows}

        assert len(rows) == 26
        assert by_key["salary"] == ("INCOME", "NONE")
        assert by_key["groceries"] == ("EXPENSE", "NEED")
        assert by_key["internal_transfer"] == ("EXCLUDED", "NONE")
        assert by_key["savings_investment"] == ("EXCLUDED", "SAVINGS")

    @pytest.mark.asyncio
    async def test_seeds_the_default_rules(self, conn):
        rows = _rows(
            conn,
            "SELECT r.kind, r.conditions, r.enabled, l.key FROM labeling_rules r "
            "JOIN labeling_rule_labels rl ON rl.rule_id = r.id "
            "JOIN labels l ON l.id = rl.label_id",
        )

        assert sorted(rows) == sorted(
            [
                ("MATCH", '[{"types": ["INTEREST"]}]', 1, "interest"),
                ("MATCH", '[{"types": ["FEE"]}]', 1, "bank_fees"),
                ("TRANSFER", '[{"max_days": 3}]', 1, "internal_transfer"),
            ]
        )

    @pytest.mark.asyncio
    async def test_leaves_settings_and_mcp_config_empty(self, conn):
        assert _rows(conn, "SELECT COUNT(*) FROM settings") == [(0,)]
        assert _rows(conn, "SELECT COUNT(*) FROM mcp_config") == [(0,)]


def _user(path) -> User:
    path.mkdir(parents=True, exist_ok=True)
    return User(id=uuid4(), username=path.name, path=path, last_login=None)


async def _login(user: User, password: str = PASSWORD):
    client = DBClient()
    manager = DBManager(client)
    await manager.initialize(DatasourceInitParams.build(user, password))
    return manager, SettingsRepository(client), client


class TestEncryptedDatabase:
    @pytest.mark.asyncio
    async def test_fresh_user_gets_defaults(self, tmp_path):
        user = _user(tmp_path / "user")

        manager, repository, client = await _login(user)

        async with client.read() as cursor:
            await cursor.execute("SELECT name FROM migrations")
            assert [row[0] for row in await cursor.fetchall()] == [GENESIS]
        assert_same_settings(await repository.load(), default_settings())
        await manager.lock()

    @pytest.mark.asyncio
    async def test_saved_settings_survive_relogin(self, tmp_path):
        user = _user(tmp_path / "user")
        manager, repository, _ = await _login(user)
        await repository.save(labeling_settings())
        await manager.lock()

        manager, repository, _ = await _login(user)

        assert_same_settings(await repository.load(), labeling_settings())
        await manager.lock()

    @pytest.mark.asyncio
    async def test_change_password_keeps_the_data(self, tmp_path):
        user = _user(tmp_path / "user")
        manager, repository, _ = await _login(user)
        await repository.save(labeling_settings())
        await manager.lock()
        data_manager = MagicMock()
        data_manager.get_user = AsyncMock(return_value=user)

        await ChangeUserPasswordImpl(DBManager(DBClient()), data_manager).execute(
            ChangePasswordRequest(
                username=user.username,
                old_password=PASSWORD,
                new_password=NEW_PASSWORD,
            )
        )

        manager, repository, _ = await _login(user, NEW_PASSWORD)
        assert_same_settings(await repository.load(), labeling_settings())
        await manager.lock()
