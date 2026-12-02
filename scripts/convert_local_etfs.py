# SPDX-License-Identifier: AGPL-3.0-only
"""Convert the local ETF list from its former pickle to the JSON both backends read.

    python scripts/convert_local_etfs.py etfs.pkl crates/infra-market/data/etfs.json

The list of the local ETF client (`LocalEtfClient`, `infra_market::instrument::
local_etf`) was a pickled dict `{isin: {...}}` of justETF's ETF data. Python's
client and the Rust one read only the ISIN, ticker, name and currency of each
entry, in the order of the dict; this script keeps exactly those, as one JSON
array of `[isin, ticker, name, currency]` (null where missing). The other fields
(WKN, size, holdings, replication, exchanges, ...) were never read and are
dropped; the pickle stays in the git history (it was
`ferrofolio/infrastructure/client/instrument/local_etf_client/etfs.pkl`).

The pickle is read with an unpickler that refuses every class, so only plain
dicts, lists, strings, numbers, booleans and None load.
"""

import argparse
import json
import pickle
import sys
from pathlib import Path

FIELDS = ("isin", "ticker", "name", "currency")


class _PlainUnpickler(pickle.Unpickler):
    def find_class(self, module, name):
        raise pickle.UnpicklingError(f"refusing {module}.{name}")


def convert(source: Path) -> list:
    with source.open("rb") as file:
        data = _PlainUnpickler(file).load()
    if not isinstance(data, dict):
        raise SystemExit("the pickle does not hold a dict")
    rows = []
    for entry in data.values():
        row = [entry.get(field) for field in FIELDS]
        for value in row:
            if value is not None and not isinstance(value, str):
                raise SystemExit(f"unexpected value {value!r}")
        rows.append(row)
    return rows


def render(rows: list) -> str:
    lines = ",\n".join(json.dumps(row, ensure_ascii=False) for row in rows)
    return "[\n" + lines + "\n]\n"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("source", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    args.output.write_text(render(convert(args.source)), encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())
