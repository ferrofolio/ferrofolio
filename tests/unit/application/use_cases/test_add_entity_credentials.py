from datetime import datetime, timezone
from unittest.mock import AsyncMock, MagicMock
from uuid import uuid4

import pytest

from application.use_cases.add_entity_credentials import AddEntityCredentialsImpl
from domain.entity_login import (
    EntityLoginRequest,
    EntityLoginResult,
    EntitySession,
    LoginResultCode,
)
from domain.native_entities import BINANCE, TRADE_REPUBLIC

BINANCE_CREDENTIALS = {"apiKey": "key", "secretKey": "secret"}


class TestAddEntityCredentials:
    def _build_use_case(self, entity=BINANCE):
        fetcher = AsyncMock()
        fetcher.login.return_value = EntityLoginResult(
            code="CREATED",
            session=EntitySession(
                creation=datetime.now(timezone.utc),
                expiration=None,
                payload={"mock": True},
            ),
        )

        credentials_port = AsyncMock()
        sessions_port = AsyncMock()
        transaction_handler_port = MagicMock()
        transaction_handler_port.start.return_value = AsyncMock()
        entity_account_port = AsyncMock()
        feature_flag_port = MagicMock()
        feature_flag_port.get_all.return_value = {}

        use_case = AddEntityCredentialsImpl(
            entity_fetchers={entity: fetcher},
            credentials_port=credentials_port,
            sessions_port=sessions_port,
            transaction_handler_port=transaction_handler_port,
            entity_account_port=entity_account_port,
            feature_flag_port=feature_flag_port,
        )
        entity_account_port.get_by_entity_id.return_value = []

        return (
            use_case,
            fetcher,
            credentials_port,
            sessions_port,
            entity_account_port,
        )

    @pytest.mark.asyncio
    async def test_entity_without_fetcher_is_unavailable(self):
        use_case, fetcher, credentials_port, sessions_port, entity_account_port = (
            self._build_use_case(BINANCE)
        )

        result = await use_case.execute(
            EntityLoginRequest(entity_id=TRADE_REPUBLIC.id, credentials={})
        )

        assert result.code == LoginResultCode.CURRENTLY_UNAVAILABLE
        fetcher.login.assert_not_awaited()
        credentials_port.save.assert_not_awaited()
        sessions_port.save.assert_not_awaited()
        entity_account_port.create.assert_not_awaited()

    @pytest.mark.asyncio
    async def test_account_scoped_login_creates_account(self):
        use_case, _, credentials_port, _, entity_account_port = self._build_use_case()

        result = await use_case.execute(
            EntityLoginRequest(
                entity_id=BINANCE.id,
                credentials=BINANCE_CREDENTIALS,
                account_name="Main",
            )
        )

        assert result.entity_account_id is not None
        entity_account_port.create.assert_awaited_once()
        account = entity_account_port.create.await_args.args[0]
        assert account.id == result.entity_account_id
        assert account.entity_id == BINANCE.id
        assert account.name == "Main"
        credentials_port.save.assert_awaited_once_with(
            result.entity_account_id,
            BINANCE.id,
            BINANCE_CREDENTIALS,
        )

    @pytest.mark.asyncio
    async def test_account_scoped_logins_without_account_id_create_distinct_accounts(
        self,
    ):
        use_case, _, _, _, entity_account_port = self._build_use_case()

        first_result = await use_case.execute(
            EntityLoginRequest(
                entity_id=BINANCE.id,
                credentials={"apiKey": "first-key", "secretKey": "first-secret"},
            )
        )
        second_result = await use_case.execute(
            EntityLoginRequest(
                entity_id=BINANCE.id,
                credentials={"apiKey": "second-key", "secretKey": "second-secret"},
            )
        )

        assert first_result.entity_account_id != second_result.entity_account_id
        assert entity_account_port.create.await_count == 2

    @pytest.mark.asyncio
    async def test_account_scoped_relogin_replaces_selected_account(self):
        use_case, _, credentials_port, sessions_port, entity_account_port = (
            self._build_use_case()
        )
        entity_account_id = uuid4()

        result = await use_case.execute(
            EntityLoginRequest(
                entity_id=BINANCE.id,
                credentials=BINANCE_CREDENTIALS,
                entity_account_id=entity_account_id,
            )
        )

        assert result.entity_account_id == entity_account_id
        credentials_port.delete.assert_awaited_once_with(entity_account_id)
        sessions_port.delete.assert_awaited_once_with(entity_account_id)
        entity_account_port.create.assert_not_awaited()
        credentials_port.save.assert_awaited_once_with(
            entity_account_id,
            BINANCE.id,
            BINANCE_CREDENTIALS,
        )
