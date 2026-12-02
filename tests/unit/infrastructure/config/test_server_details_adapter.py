from argparse import Namespace

import pytest

from infrastructure.config import server_details_adapter
from infrastructure.config.server_details_adapter import (
    ServerDetailsAdapter,
    detect_os_version,
    running_in_container,
)


class TestDetectOsVersion:
    def test_returns_mac_version_on_macos(self, monkeypatch):
        monkeypatch.setattr(server_details_adapter.platform, "system", lambda: "Darwin")
        monkeypatch.setattr(
            server_details_adapter.platform,
            "mac_ver",
            lambda: ("15.3.1", ("", "", ""), "arm64"),
        )

        assert detect_os_version() == "15.3.1"

    def test_joins_release_and_build_on_windows(self, monkeypatch):
        monkeypatch.setattr(
            server_details_adapter.platform, "system", lambda: "Windows"
        )
        monkeypatch.setattr(
            server_details_adapter.platform,
            "win32_ver",
            lambda: ("11", "10.0.22631", "SP0", "Multiprocessor Free"),
        )

        assert detect_os_version() == "11 10.0.22631"

    def test_returns_kernel_release_on_linux(self, monkeypatch):
        monkeypatch.setattr(server_details_adapter.platform, "system", lambda: "Linux")
        monkeypatch.setattr(
            server_details_adapter.platform, "release", lambda: "6.8.0-51-generic"
        )

        assert detect_os_version() == "6.8.0-51-generic"

    def test_returns_none_when_unknown(self, monkeypatch):
        monkeypatch.setattr(server_details_adapter.platform, "system", lambda: "Linux")
        monkeypatch.setattr(server_details_adapter.platform, "release", lambda: "")

        assert detect_os_version() is None


class TestRunningInContainer:
    @pytest.fixture(autouse=True)
    def _no_container_markers(self, monkeypatch):
        monkeypatch.delenv("FERROFOLIO_CONTAINER", raising=False)
        monkeypatch.setattr(
            server_details_adapter.Path, "exists", lambda self: False, raising=False
        )
        monkeypatch.setattr(
            server_details_adapter.Path,
            "read_text",
            lambda self, *args, **kwargs: (_ for _ in ()).throw(OSError()),
            raising=False,
        )

    def test_uses_the_declared_container(self, monkeypatch):
        monkeypatch.setenv("FERROFOLIO_CONTAINER", "true")

        assert running_in_container() is True

    def test_a_declared_false_overrides_the_markers(self, monkeypatch):
        monkeypatch.setenv("FERROFOLIO_CONTAINER", "false")
        monkeypatch.setattr(
            server_details_adapter.Path, "exists", lambda self: True, raising=False
        )

        assert running_in_container() is False

    def test_detects_docker_env_file(self, monkeypatch):
        monkeypatch.setattr(
            server_details_adapter.Path,
            "exists",
            lambda self: str(self) == "/.dockerenv",
            raising=False,
        )

        assert running_in_container() is True

    def test_detects_container_cgroup(self, monkeypatch):
        monkeypatch.setattr(
            server_details_adapter.Path,
            "read_text",
            lambda self, *args, **kwargs: "0::/kubepods/besteffort/pod123",
            raising=False,
        )

        assert running_in_container() is True

    def test_defaults_to_no_container(self):
        assert running_in_container() is False


class TestBackendOptions:
    @pytest.mark.asyncio
    async def test_reports_the_public_port_behind_the_rust_server(self):
        adapter = ServerDetailsAdapter(Namespace(port=43731, public_port=7592))

        details = await adapter.get_backend_details()

        assert details.options.port == 7592

    @pytest.mark.asyncio
    async def test_reports_the_port_when_serving_directly(self):
        adapter = ServerDetailsAdapter(Namespace(port=7592, public_port=None))

        details = await adapter.get_backend_details()

        assert details.options.port == 7592
