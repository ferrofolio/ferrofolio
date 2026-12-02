import json
import logging
from pathlib import Path
from typing import Optional

from domain.instrument import (
    InstrumentDataRequest,
    InstrumentInfo,
    InstrumentOverview,
    InstrumentType,
)

# One list for both backends (scripts/convert_local_etfs.py):
# crates/infra-market/data/etfs.json next to the package directory, in the
# repository and in the image (Dockerfile).
_JSON_PATH = (
    Path(__file__).resolve().parents[5]
    / "crates"
    / "infra-market"
    / "data"
    / "etfs.json"
)
_FIELDS = ("isin", "ticker", "name", "currency")


class LocalEtfClient:
    def __init__(self) -> None:
        self._data: Optional[dict] = None
        self._log = logging.getLogger(__name__)

    def _load(self) -> dict:
        if self._data is None:
            with open(_JSON_PATH, encoding="utf-8") as f:
                rows = json.load(f)
            self._data = {
                index: dict(zip(_FIELDS, row)) for index, row in enumerate(rows)
            }
        return self._data

    async def search(self, request: InstrumentDataRequest) -> list[InstrumentOverview]:
        if request.type != InstrumentType.ETF:
            return []

        query = request.isin or request.ticker or request.name
        if not query:
            return []

        query_lower = query.strip().lower()
        if not query_lower:
            return []

        results: list[InstrumentOverview] = []
        for entry in self._load().values():
            isin = (entry.get("isin") or "").lower()
            ticker = (entry.get("ticker") or "").lower()
            name = (entry.get("name") or "").lower()

            if (
                isin.startswith(query_lower)
                or ticker.startswith(query_lower)
                or name.startswith(query_lower)
            ):
                results.append(
                    InstrumentOverview(
                        isin=entry.get("isin"),
                        name=entry.get("name"),
                        currency=entry.get("currency"),
                        symbol=entry.get("ticker"),
                        type=InstrumentType.ETF,
                        price=None,
                    )
                )

        return results

    async def get_instrument_info(
        self, query: str, instrument_type: InstrumentType
    ) -> Optional[InstrumentInfo]:
        return None
