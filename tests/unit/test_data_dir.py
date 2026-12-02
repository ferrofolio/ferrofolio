# SPDX-License-Identifier: AGPL-3.0-only
"""The default data directory."""

import sys
from pathlib import Path

import appdirs

import args as args_module
from args import app_args, parse_args
from data_dir import default_data_dir


def test_default_data_dir_is_ferrofolio_in_the_user_data_location():
    assert default_data_dir() == Path(appdirs.user_data_dir("Ferrofolio", False))


def test_data_and_log_directory_default_to_none_in_the_parser():
    parsed = app_args().parse_args([])

    assert parsed.data_dir is None
    assert parsed.log_dir is None


def _parse(monkeypatch, argv):
    monkeypatch.setattr(sys, "argv", ["ferrofolio", *argv])
    monkeypatch.setattr(args_module, "configure_logging", lambda parsed: None)
    return parse_args()


def test_explicit_data_dir_skips_the_default(tmp_path, monkeypatch):
    def unexpected():
        raise AssertionError("the default directory must not be resolved")

    monkeypatch.setattr(args_module, "default_data_dir", unexpected)
    explicit = tmp_path / "storage"

    parsed = _parse(monkeypatch, ["--data-dir", str(explicit)])

    assert parsed.data_dir == explicit
    assert parsed.log_dir == explicit / "logs"
    assert explicit.is_dir()


def test_default_data_dir_is_resolved_and_logs_follow_it(tmp_path, monkeypatch):
    default = tmp_path / "Ferrofolio"
    monkeypatch.setattr(args_module, "default_data_dir", lambda: default)

    parsed = _parse(monkeypatch, ["--log-dir", str(tmp_path / "elsewhere")])

    assert parsed.data_dir == default
    assert parsed.log_dir == str(tmp_path / "elsewhere")
    assert default.is_dir()
