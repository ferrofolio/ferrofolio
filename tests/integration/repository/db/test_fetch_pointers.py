import sqlite3
from datetime import date
from uuid import uuid4

import pytest
import pytest_asyncio

from domain.fetch_pointer import FetchPointer
from infrastructure.repository.db.client import DBClient
from infrastructure.repository.db.upgrader import DatabaseUpgrader
from infrastructure.repository.db.version_registry import versions
from infrastructure.repository.fetch.fetch_pointers_repository import (
    FetchPointersRepository,
)


@pytest_asyncio.fixture
async def setup():
    connection = sqlite3.connect(":memory:")
    connection.row_factory = sqlite3.Row
    connection.execute("PRAGMA foreign_keys = ON")
    client = DBClient(connection)
    await DatabaseUpgrader(client, versions).upgrade()
    yield client, connection
    connection.close()


@pytest.mark.asyncio
async def test_fetch_pointers_are_account_scoped_and_upserted(setup):
    client, connection = setup
    repository = FetchPointersRepository(client)
    entity_id = uuid4()
    first_account_id = uuid4()
    second_account_id = uuid4()
    connection.executemany(
        "INSERT INTO entities (id, name, type, origin) "
        "VALUES (?, 'Bank', 'FINANCIAL_INSTITUTION', 'MANUAL')",
        [(str(entity_id),)],
    )
    connection.executemany(
        "INSERT INTO entity_accounts (id, entity_id, created_at) VALUES (?, ?, ?)",
        [
            (str(first_account_id), str(entity_id), "2025-01-01"),
            (str(second_account_id), str(entity_id), "2025-01-01"),
        ],
    )
    connection.commit()

    first_pointer = FetchPointer(
        entity_id=entity_id,
        entity_account_id=first_account_id,
        key="fund_orders:one",
        threshold=date(2025, 1, 1),
    )
    second_pointer = FetchPointer(
        entity_id=entity_id,
        entity_account_id=second_account_id,
        key="fund_orders:one",
        threshold=date(2025, 2, 1),
    )
    await repository.save([first_pointer, second_pointer])

    updated_pointer = FetchPointer(
        entity_id=entity_id,
        entity_account_id=first_account_id,
        key="fund_orders:one",
        threshold=date(2025, 3, 1),
    )
    await repository.save([updated_pointer])

    assert await repository.get_by_entity_account_id(first_account_id) == [
        updated_pointer
    ]
    assert await repository.get_by_entity_account_id(second_account_id) == [
        second_pointer
    ]

    await repository.delete_by_entity_account_id(first_account_id)

    assert await repository.get_by_entity_account_id(first_account_id) == []
    assert await repository.get_by_entity_account_id(second_account_id) == [
        second_pointer
    ]
