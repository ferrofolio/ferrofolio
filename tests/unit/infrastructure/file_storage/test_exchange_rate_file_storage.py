import asyncio
import json
import os

from domain.dezimal import Dezimal
from infrastructure.file_storage.exchange_rate_file_storage import (
    ExchangeRateFileStorage,
)


def _run(coroutine):
    return asyncio.run(coroutine)


def _write(path, rates, last_saved="2026-11-18T12:00:00+01:00", mtime=None):
    path.write_text(json.dumps({"last_saved": last_saved, "rates": rates}))
    if mtime is not None:
        os.utime(path, ns=(mtime, mtime))


class TestExchangeRateFileStorage:
    def test_keeps_the_saved_dict_while_the_file_is_unchanged(self, tmp_path):
        storage = ExchangeRateFileStorage(str(tmp_path))
        rates = {"EUR": {"USD": Dezimal("1.05")}}
        _run(storage.save(rates))
        # The use case goes on changing the same dict; the storage shows it.
        rates["EUR"]["GBP"] = Dezimal("0.83")
        assert _run(storage.get()) is rates
        assert not (tmp_path / "rates.json.tmp").exists()

    def test_reads_the_file_again_when_another_process_rewrote_it(self, tmp_path):
        path = tmp_path / "rates.json"
        _write(path, {"EUR": {"USD": "1.1"}}, mtime=1_000_000_000)
        storage = ExchangeRateFileStorage(str(tmp_path))
        assert _run(storage.get()) == {"EUR": {"USD": Dezimal("1.1")}}

        _write(
            path,
            {"EUR": {"USD": "1.2", "SEK": "11.5"}},
            last_saved="2026-11-18T13:00:00+01:00",
            mtime=2_000_000_000,
        )
        assert _run(storage.get()) == {
            "EUR": {"USD": Dezimal("1.2"), "SEK": Dezimal("11.5")}
        }
        assert _run(storage.get_last_saved()).isoformat() == (
            "2026-11-18T13:00:00+01:00"
        )

    def test_a_second_storage_sees_what_the_first_saved(self, tmp_path):
        first = ExchangeRateFileStorage(str(tmp_path))
        second = ExchangeRateFileStorage(str(tmp_path))
        assert _run(second.get()) == {}
        _run(first.save({"USD": {"EUR": Dezimal("0.95")}}))
        assert _run(second.get()) == {"USD": {"EUR": Dezimal("0.95")}}
        assert _run(second.get_last_saved()) is not None

    def test_a_vanished_file_keeps_the_rates_in_memory(self, tmp_path):
        storage = ExchangeRateFileStorage(str(tmp_path))
        _run(storage.save({"EUR": {"USD": Dezimal("1.05")}}))
        os.remove(tmp_path / "rates.json")
        assert _run(storage.get()) == {"EUR": {"USD": Dezimal("1.05")}}
