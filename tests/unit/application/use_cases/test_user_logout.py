import pytest
from unittest.mock import AsyncMock, MagicMock

from application.use_cases.user_logout import UserLogoutImpl


class TestUserLogoutExecute:
    @pytest.mark.asyncio
    async def test_execute_locks_source_initiator(self):
        source_initiator = AsyncMock()
        use_case = UserLogoutImpl(source_initiator=source_initiator)

        await use_case.execute()

        source_initiator.lock.assert_called_once()

    @pytest.mark.asyncio
    async def test_execute_clears_telemetry_user(self):
        error_reporter = MagicMock()
        use_case = UserLogoutImpl(
            source_initiator=AsyncMock(),
            error_reporter=error_reporter,
        )

        await use_case.execute()

        error_reporter.set_user.assert_called_once_with(None)

    @pytest.mark.asyncio
    async def test_execute_releases_agent_runtimes_before_locking(self):
        calls = []
        agent_runtime_port = AsyncMock()
        agent_runtime_port.release_all.side_effect = lambda: calls.append("release")
        source_initiator = AsyncMock()
        source_initiator.lock.side_effect = lambda: calls.append("lock")
        use_case = UserLogoutImpl(
            source_initiator=source_initiator,
            agent_runtime_port=agent_runtime_port,
        )

        await use_case.execute()

        assert calls == ["release", "lock"]

    @pytest.mark.asyncio
    async def test_execute_revokes_api_sessions_before_locking(self):
        calls = []
        api_session_port = MagicMock()
        api_session_port.revoke_all.side_effect = lambda: calls.append("revoke")
        source_initiator = AsyncMock()
        source_initiator.lock.side_effect = lambda: calls.append("lock")
        use_case = UserLogoutImpl(
            source_initiator=source_initiator,
            api_session_port=api_session_port,
        )

        await use_case.execute()

        assert calls == ["revoke", "lock"]
