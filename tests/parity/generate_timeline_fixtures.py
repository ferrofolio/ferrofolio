# SPDX-License-Identifier: AGPL-3.0-only
"""Generate the parity fixtures of the gains timeline's calculation.

    python tests/parity/generate_timeline_fixtures.py --output crates/server/tests/fixtures/gains_timeline_functions.json
    python tests/parity/generate_timeline_fixtures.py --check crates/server/tests/fixtures/gains_timeline_functions.json

The unit tests of the gains timeline (tests/unit/application/use_cases/
test_get_gains_timeline.py and test_gains_timeline_*.py) build hundreds of
timelines from hand-made snapshots, transactions, settlements, splits, rates,
metal prices and instrument prices. This generator runs them with pytest and
records every calculation the use case performs: what its ports returned, the
market data it was given, the day it ran on and the timeline it answered. The
Rust test crates/server/tests/parity_gains_functions.rs feeds the same inputs to
the Rust calculation and requires the same timeline.

The clock is fixed at TODAY for the whole run, Python's hash seed at 0 and the
random ids of the tests are replaced by counted ones, so that the recording does
not change from one run to the next. A test's own assertions do not matter here:
the recording keeps whatever the use case computed.

--check exits with status 1 when the file does not match what Python computes
now.
"""

import argparse
import copy
import json
import logging
import os
import sys
import uuid
from datetime import date, datetime, timedelta
from pathlib import Path

from ci_python import require_ci_python

ROOT = Path(__file__).resolve().parents[2]
TODAY = date(2026, 11, 18)
TEST_FILES = [
    "tests/unit/application/use_cases/test_get_gains_timeline.py",
    "tests/unit/application/use_cases/test_gains_timeline_market_flows.py",
    "tests/unit/application/use_cases/test_gains_timeline_split_checks.py",
]
GENERATED_BY = "tests/parity/generate_timeline_fixtures.py"


def _reexec_with_fixed_hash_seed():
    """Set iteration orders depend on the hash seed; the recording fixes it."""
    if os.environ.get("PYTHONHASHSEED") != "0":
        env = dict(os.environ, PYTHONHASHSEED="0")
        os.execve(sys.executable, [sys.executable, *sys.argv], env)


def _decimal(value):
    return None if value is None else str(value)


def _date(value):
    return None if value is None else value.isoformat()


def _enum(value):
    return None if value is None else value.value


def _valuation(valuation):
    return {
        "product_type": valuation.product_type.value,
        "asset_key": valuation.asset_key,
        "currency": valuation.currency,
        "market_value": _decimal(valuation.market_value),
        "portfolio_name": valuation.portfolio_name,
        "equity_type": _enum(valuation.equity_type),
        "quantity": _decimal(valuation.quantity),
        "cost_basis": _decimal(valuation.cost_basis),
        "interest_rate": _decimal(valuation.interest_rate),
        "start_date": _date(valuation.start_date),
        "maturity": _date(valuation.maturity),
        "extended_maturity": _date(valuation.extended_maturity),
        "extended_interest_rate": _decimal(valuation.extended_interest_rate),
        "late_interest_rate": _decimal(valuation.late_interest_rate),
        "commodity_type": _enum(valuation.commodity_type),
        "weight": _decimal(valuation.weight),
        "weight_unit": _enum(valuation.weight_unit),
        "wallet_id": None if valuation.wallet_id is None else str(valuation.wallet_id),
    }


def _snapshot(snapshot):
    return {
        "holder": snapshot.holder,
        "moment": snapshot.moment.isoformat(),
        "valuations": [_valuation(valuation) for valuation in snapshot.valuations],
        "holder_deleted_at": _date(snapshot.holder_deleted_at),
    }


def _flow(flow):
    return {
        "holder": flow.holder,
        "product_type": flow.product_type.value,
        "asset_key": flow.asset_key,
        "moment": flow.moment.isoformat(),
        "amount": _decimal(flow.amount),
        "currency": flow.currency,
        "portfolio_name": flow.portfolio_name,
        "equity_type": _enum(flow.equity_type),
        "quantity": _decimal(flow.quantity),
        "price": _decimal(flow.price),
        "split_ratio": _decimal(flow.split_ratio),
        "net_amount": _decimal(flow.net_amount),
        "fees": _decimal(flow.fees),
        "retentions": _decimal(flow.retentions),
        "transaction_type": _enum(flow.transaction_type),
        "wallet_id": None if flow.wallet_id is None else str(flow.wallet_id),
        "name": flow.name,
        "related_portfolios": list(flow.related_portfolios),
    }


def _settlement(settlement):
    return {
        "holder": settlement.holder,
        "product_type": settlement.product_type.value,
        "asset_key": settlement.asset_key,
        "moment": settlement.moment.isoformat(),
        "net_proceeds": _decimal(settlement.net_proceeds),
        "currency": settlement.currency,
    }


def _split(split):
    return {
        "product_type": split.product_type.value,
        "asset_key": split.asset_key,
        "day": split.day.isoformat(),
        "ratio": _decimal(split.ratio),
    }


def _query(query):
    return {
        "assets": [
            {
                "product_type": asset.product_type.value,
                "asset_keys": list(asset.asset_keys),
                "portfolio_names": list(asset.portfolio_names),
                "equity_types": [equity.value for equity in asset.equity_types],
                "wallet_ids": [str(wallet) for wallet in asset.wallet_ids],
            }
            for asset in query.assets
        ],
        "base_currency": query.base_currency,
        "from_date": _date(query.from_date),
        "to_date": _date(query.to_date),
        "accrue_fixed_income": query.accrue_fixed_income.value,
        "calculation_mode": query.calculation_mode.value,
    }


def _rates(rates):
    if not isinstance(rates, dict):
        return {}
    return {
        str(target): {str(source): str(rate) for source, rate in quotes.items()}
        for target, quotes in rates.items()
    }


def _historic(historic):
    if historic is None:
        return None
    return [
        [
            commodity.value,
            None
            if rates is None
            else {
                "unit": rates.unit.value,
                "days": [day.isoformat() for day in rates.days],
                "prices": [
                    [currency, [str(price) for price in prices]]
                    for currency, prices in rates.prices.items()
                ],
            },
        ]
        for commodity, rates in historic.items()
    ]


def _instrument_key(key):
    product_type, asset_key = key
    return [product_type.value, asset_key]


def _replay(history, splits):
    return {
        "prices": [
            [
                _instrument_key(key),
                [[day.isoformat(), str(price)] for day, price in prices.items()],
            ]
            for key, prices in history.items()
        ],
        "splits": [
            [
                _instrument_key(key),
                [[day.isoformat(), str(ratio)] for day, ratio in ratios.items()],
            ]
            for key, ratios in splits.items()
        ],
    }


def _plain(value):
    """A value the instrument ports gave or took, as JSON; a mock of the tests
    as "<mock>"."""
    from unittest.mock import Mock

    from domain.instrument import InstrumentDataRequest
    from domain.instrument_history import InstrumentPricePoint, InstrumentSplit

    if isinstance(value, Mock):
        return "<mock>"
    if value is None or isinstance(value, (bool, str)):
        return value
    if isinstance(value, (date, datetime)):
        return value.isoformat()
    if isinstance(value, InstrumentDataRequest):
        return {
            "type": value.type.value,
            "isin": value.isin,
            "name": value.name,
            "ticker": value.ticker,
            "currency": value.currency,
        }
    if isinstance(value, InstrumentPricePoint):
        return [value.date.isoformat(), str(value.price), value.currency]
    if isinstance(value, InstrumentSplit):
        return [value.date.isoformat(), str(value.ratio)]
    if isinstance(value, (set, frozenset)):
        return sorted(_plain(item) for item in value)
    if isinstance(value, (list, tuple)):
        return [_plain(item) for item in value]
    return str(value)


_STORAGE_METHODS = (
    "get_history",
    "upsert",
    "get_covered_range",
    "get_resolved_symbol",
    "save_resolved_symbol",
    "get_splits",
    "save_splits",
    "is_splits_checked",
    "mark_splits_checked",
    "get_empty_gap_days",
    "mark_empty_gap_days",
    "is_no_result",
    "mark_no_result",
)


def _storage_result(method, result):
    """What the use case reads of a storage answer: truth values of the checks,
    the members of the known empty days (a mock contains nothing)."""
    from unittest.mock import Mock

    if method in ("is_splits_checked", "is_no_result"):
        return bool(result)
    if method == "get_empty_gap_days" and isinstance(result, Mock):
        return []
    if method in (
        "upsert",
        "save_resolved_symbol",
        "save_splits",
        "mark_splits_checked",
        "mark_empty_gap_days",
        "mark_no_result",
    ):
        return None
    return _plain(result)


def _recording_ports(provider, storage, calls):
    """Proxies of the instrument history provider and storage that record every
    call with its arguments and what the use case reads of its answer."""
    from domain.exception.exceptions import InstrumentProviderUnavailable

    def record(port, method, args, result):
        calls.append(
            {
                "port": port,
                "method": method,
                "args": _plain(list(args)),
                "result": result,
            }
        )

    recording_provider = None
    if provider is not None:
        attributes = {}

        async def get_history(self, *args):
            try:
                result = await provider.get_history(*args)
            except InstrumentProviderUnavailable:
                record("provider", "get_history", args, {"unavailable": True})
                raise
            record("provider", "get_history", args, _plain(result))
            return result

        attributes["get_history"] = get_history
        if getattr(provider, "get_splits", None) is not None:

            async def get_splits(self, *args):
                result = await provider.get_splits(*args)
                record("provider", "get_splits", args, _plain(result))
                return result

            attributes["get_splits"] = get_splits
        recording_provider = type("RecordingProvider", (), attributes)()

    recording_storage = None
    if storage is not None:
        attributes = {}
        for method in _STORAGE_METHODS:

            def make(method):
                async def call(self, *args, **kwargs):
                    result = await getattr(storage, method)(*args, **kwargs)
                    # The keywords (`source=`) follow the positions in order.
                    arguments = [*args, *kwargs.values()]
                    record(
                        "storage", method, arguments, _storage_result(method, result)
                    )
                    return result

                return call

            attributes[method] = make(method)
        recording_storage = type("RecordingStorage", (), attributes)()
    return recording_provider, recording_storage


def _metrics(metrics):
    """[value, cost_basis, net_contributions, gain, period_return, index]."""
    return [
        _decimal(metrics.value),
        _decimal(metrics.cost_basis),
        _decimal(metrics.net_contributions),
        _decimal(metrics.gain),
        _decimal(metrics.period_return),
        _decimal(metrics.index),
    ]


def _points(points):
    """Runs of consecutive days with the same figures, as [first day, number of
    days, metrics, breakdown, estimated], which keeps long flat replays small."""
    runs = []
    previous_day = None
    for point in points:
        body = [
            _metrics(point.metrics),
            [
                [product_type, _metrics(metrics)]
                for product_type, metrics in point.breakdown.items()
            ],
            point.estimated,
        ]
        if (
            runs
            and previous_day is not None
            and point.date == previous_day + timedelta(days=1)
            and runs[-1][2:] == body
        ):
            runs[-1][1] += 1
        else:
            runs.append([point.date.isoformat(), 1, *body])
        previous_day = point.date
    return runs


def _timeline(timeline):
    return {
        "currency": timeline.currency,
        "method": timeline.method.value,
        "basis": timeline.basis.value,
        "quality": timeline.quality.value,
        "basis_status": timeline.basis_status.value,
        "xirr": _decimal(timeline.xirr),
        "annualized_xirr": _decimal(timeline.annualized_xirr),
        "opening_value": _decimal(timeline.opening_value),
        "warnings": [warning.value for warning in timeline.warnings],
        "not_applicable_reasons": [
            reason.value for reason in timeline.not_applicable_reasons
        ],
        "points": _points(timeline.points),
    }


class Recorder:
    """A pytest plugin that records every timeline the use case computes."""

    def __init__(self, gains_module, test_modules):
        self.gains_module = gains_module
        self.test_modules = test_modules
        self.records = []
        self.current_test = None
        self.calls = 0

    def pytest_runtest_setup(self, item):
        self.current_test = item.nodeid
        self.calls = 0
        counter = iter(range(1, 1_000_000))

        def counted_uuid4():
            return uuid.UUID(int=next(counter))

        for module in self.test_modules:
            if hasattr(module, "uuid4"):
                module.uuid4 = counted_uuid4

    def install(self):
        recorder = self
        impl = self.gains_module.GetGainsTimelineImpl
        original_execute = impl.execute

        async def execute(use_case, query):
            record = {"query": _query(query)}
            state = {"computed": False}
            original_port = use_case._port
            original_rates = use_case._exchange_rate_storage
            original_historic = use_case._resolve_historic_rates
            original_replay = use_case._load_replay_history
            original_calculate = use_case._calculate
            original_snapshots = use_case._calculate_snapshots
            original_provider = use_case._instrument_history_provider
            original_storage = use_case._instrument_price_history
            instrument_calls = []
            record["instruments"] = {
                "provider": original_provider is not None,
                "storage": original_storage is not None,
                "has_get_splits": getattr(original_provider, "get_splits", None)
                is not None,
                "calls": instrument_calls,
            }
            (
                use_case._instrument_history_provider,
                use_case._instrument_price_history,
            ) = _recording_ports(original_provider, original_storage, instrument_calls)

            class Port:
                async def get_asset_snapshots(self, *args, **kwargs):
                    result = await original_port.get_asset_snapshots(*args, **kwargs)
                    record["snapshots"] = [_snapshot(item) for item in result]
                    return result

                async def get_flows(self, *args, **kwargs):
                    result = await original_port.get_flows(*args, **kwargs)
                    record["flows"] = [_flow(item) for item in result]
                    return result

                async def get_settlements(self, *args, **kwargs):
                    result = await original_port.get_settlements(*args, **kwargs)
                    record["settlements"] = [_settlement(item) for item in result]
                    return result

                async def get_split_ratios(self, *args, **kwargs):
                    result = await original_port.get_split_ratios(*args, **kwargs)
                    record["split_ratios"] = (
                        [_split(item) for item in result]
                        if isinstance(result, list)
                        else []
                    )
                    return result

                async def get_data_version(self):
                    return await original_port.get_data_version()

            class Rates:
                async def get(self):
                    result = await original_rates.get()
                    record["rates"] = _rates(copy.deepcopy(result))
                    return result

            async def resolve_historic(*args, **kwargs):
                result = await original_historic(*args, **kwargs)
                record["historic"] = _historic(result)
                return result

            async def load_replay(*args, **kwargs):
                result = await original_replay(*args, **kwargs)
                record["replay"] = _replay(result or {}, use_case._splits_by_key)
                return result

            def calculate(*args, **kwargs):
                state["computed"] = True
                return original_calculate(*args, **kwargs)

            def calculate_snapshots(*args, **kwargs):
                state["computed"] = True
                return original_snapshots(*args, **kwargs)

            now = recorder.gains_module.datetime.now(
                recorder.gains_module.tzlocal()
            ).date()
            record["today"] = now.isoformat()
            use_case._port = Port()
            use_case._exchange_rate_storage = Rates()
            use_case._resolve_historic_rates = resolve_historic
            use_case._load_replay_history = load_replay
            use_case._calculate = calculate
            use_case._calculate_snapshots = calculate_snapshots
            try:
                result = await original_execute(use_case, query)
                record["result"] = _timeline(result)
                return result
            except Exception as error:
                record["error"] = type(error).__name__
                raise
            finally:
                use_case._port = original_port
                use_case._exchange_rate_storage = original_rates
                use_case._instrument_history_provider = original_provider
                use_case._instrument_price_history = original_storage
                del use_case._resolve_historic_rates
                del use_case._load_replay_history
                del use_case._calculate
                del use_case._calculate_snapshots
                # Only calculations count; a cached answer computes nothing,
                # and an error before the calculation has nothing to compare.
                if state["computed"] and "snapshots" in record:
                    recorder.calls += 1
                    record["name"] = f"{recorder.current_test} #{recorder.calls}"
                    record.setdefault("flows", [])
                    record.setdefault("settlements", [])
                    record.setdefault("split_ratios", [])
                    record.setdefault("rates", {})
                    recorder.records.append(record)

        impl.execute = execute


class FixedDate(date):
    @classmethod
    def today(cls):
        return TODAY


class FixedDatetime(datetime):
    @classmethod
    def now(cls, tz=None):
        return datetime(TODAY.year, TODAY.month, TODAY.day, 12, tzinfo=tz)


def generate():
    sys.path.insert(0, str(ROOT / "ferrofolio"))
    sys.path.insert(0, str(ROOT))
    os.chdir(ROOT)
    logging.disable(logging.CRITICAL)
    import importlib

    import pytest

    gains_module = importlib.import_module("application.use_cases.get_gains_timeline")
    gains_module.datetime = FixedDatetime
    test_modules = []
    for path in TEST_FILES:
        name = path.removesuffix(".py").replace("/", ".")
        module = importlib.import_module(name)
        if hasattr(module, "date"):
            module.date = FixedDate
        test_modules.append(module)
    recorder = Recorder(gains_module, test_modules)
    recorder.install()
    pytest.main([*TEST_FILES, "-q", "-p", "no:cacheprovider"], plugins=[recorder])
    return {
        "generated_by": GENERATED_BY,
        "today": TODAY.isoformat(),
        "cases": recorder.records,
    }


def render(fixtures):
    lines = ["{"]
    lines.append(f'  "generated_by": {json.dumps(fixtures["generated_by"])},')
    lines.append(f'  "today": {json.dumps(fixtures["today"])},')
    lines.append('  "cases": [')
    lines.append(
        ",\n".join(
            "    " + json.dumps(case, sort_keys=True, ensure_ascii=False)
            for case in fixtures["cases"]
        )
    )
    lines.append("  ]")
    lines.append("}")
    return "\n".join(lines) + "\n"


def main():
    _reexec_with_fixed_hash_seed()
    require_ci_python()
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--output", type=Path, help="write the fixtures to this file")
    group.add_argument("--check", type=Path, help="compare the fixtures in this file")
    args = parser.parse_args()
    output = args.output.resolve() if args.output else None
    check = args.check.resolve() if args.check else None

    rendered = render(generate())
    if output:
        output.write_text(rendered, encoding="utf-8")
        return 0
    if check.read_text(encoding="utf-8") != rendered:
        print(f"{check} is out of date; regenerate it with --output", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
