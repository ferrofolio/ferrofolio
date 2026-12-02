from unittest.mock import AsyncMock

import pytest

from infrastructure.client.instrument.extraetf_client import ExtraEtfClient


@pytest.mark.asyncio
async def test_the_search_url_has_one_slash():
    """extraETF answers `//api-v3/...` with 404 (fixed in slice P8b)."""
    client = ExtraEtfClient()
    response = AsyncMock()
    response.ok = True
    response.json.return_value = {"docs": []}
    client._session = AsyncMock()
    client._session.get.return_value = response
    await ExtraEtfClient._search.__wrapped__(client, "World")
    url = client._session.get.call_args.args[0]
    assert url == "https://extraetf.com/api-v3/search/full/"
