from datetime import datetime, timezone

import pytest

from domain.settings import (
    CURRENT_VERSION,
    MAX_AI_PROVIDERS,
    AIConfig,
    AIImportConfig,
    EditMode,
    ExternalLabelingConfig,
    PartialSettings,
    SettingsSection,
)
from infrastructure.config.base_config import BASE_CONFIG
from infrastructure.repository.settings.settings_mapper import (
    SECTION_TYPES,
    deserialize_section,
    parse_section,
    parse_timestamp,
    sections_to_partial_settings,
    sections_to_settings,
    serialize_section,
    settings_to_sections,
)
from tests.settings_samples import (
    SECTION_KEYS,
    assert_same_settings,
    custom_settings,
    default_settings,
    labeling_settings,
)


class TestProviders:
    @pytest.mark.parametrize(
        "providers", [[], [{"provider": "OPENAI", "model": "gpt-6-luna"}]]
    )
    def test_single_provider_fields_are_not_kept(self, providers):
        settings = parse_section(
            "labeling",
            {
                "external": {
                    "provider": "OPENROUTER",
                    "model": "old",
                    "providers": providers,
                }
            },
        )
        stored = settings_to_sections(PartialSettings(labeling=settings))["labeling"][
            "external"
        ]

        assert stored["providers"] == [
            {**entry, "upstreamProvider": None} for entry in providers
        ]
        assert "provider" not in stored
        assert "model" not in stored
        assert "upstreamProvider" not in stored

    @pytest.mark.parametrize(
        "providers",
        [
            [
                {"provider": "OPENAI", "model": str(index)}
                for index in range(MAX_AI_PROVIDERS + 1)
            ],
            [{"provider": "OPENAI", "model": "same"}] * 2,
            [{"provider": "OPENAI", "model": "  "}],
            [{"provider": "", "model": "model"}],
        ],
    )
    @pytest.mark.parametrize(
        "config_type", [ExternalLabelingConfig, AIConfig, AIImportConfig]
    )
    def test_rejects_invalid_priorities(self, providers, config_type):
        with pytest.raises(ValueError):
            config_type(providers=providers)

    def test_ai_section_round_trips_and_defaults_when_missing(self):
        entries = [
            {"provider": "OPENAI", "model": "gpt-6-luna", "upstreamProvider": None}
        ]
        ai = parse_section("ai", {"providers": entries})
        assert settings_to_sections(PartialSettings(ai=ai))["ai"] == {
            "providers": entries
        }
        assert sections_to_settings({}, "now").ai.providers == []
        importing = parse_section("importing", {}).ai
        assert (importing.providers, importing.instructions) == ([], None)


class TestSectionsToSettings:
    def test_empty_sections_returns_defaults(self):
        settings = sections_to_settings({}, "2026-01-01T00:00:00+00:00")

        assert settings.lastUpdate == "2026-01-01T00:00:00+00:00"
        assert settings.version == CURRENT_VERSION
        assert_same_settings(settings, default_settings())

    def test_defaults_are_not_shared_with_base_config(self):
        settings = sections_to_settings({}, "x")
        settings.assets.crypto.stablecoins.append("NEW")

        assert "NEW" not in BASE_CONFIG.assets.crypto.stablecoins

    def test_invalid_section_falls_back_to_default(self):
        sections = settings_to_sections(custom_settings())
        sections["general"] = {"editMode": "BOGUS"}
        sections["data"] = "not an object"

        settings = sections_to_settings(sections, "x")

        expected = custom_settings()
        assert settings.general == default_settings().general
        assert settings.data == default_settings().data
        assert settings.assets == expected.assets
        assert settings.importing == expected.importing

    def test_unknown_sections_are_ignored(self):
        sections = {"future": {"anything": 1}}

        settings = sections_to_settings(sections, "x")

        assert_same_settings(settings, default_settings())

    def test_stored_sheets_settings_are_ignored(self):
        sheets = {"globals": {"spreadsheetId": "sheet"}, "position": [{"range": "A"}]}
        sections = {
            "export": {"sheets": sheets},
            "importing": {"sheets": sheets, "ai": {"instructions": "Be brief"}},
        }

        settings = sections_to_settings(sections, "x")

        assert settings.importing.ai.instructions == "Be brief"
        assert "sheets" not in settings_to_sections(settings)["importing"]
        assert "export" not in settings_to_sections(settings)


class TestSectionsToPartialSettings:
    def test_only_requested_keys_are_included(self):
        sections = settings_to_sections(custom_settings())

        partial = sections_to_partial_settings(sections, ["general", "importing"], "ts")

        assert partial.included_sections() == [
            SettingsSection.GENERAL,
            SettingsSection.IMPORTING,
        ]
        assert partial.general == custom_settings().general
        assert partial.importing == custom_settings().importing
        assert partial.lastUpdate == "ts"
        assert partial.version == CURRENT_VERSION

    def test_missing_or_invalid_sections_fall_back_to_defaults(self):
        partial = sections_to_partial_settings(
            {"general": {"editMode": "BOGUS"}}, ["general", "assets"], "x"
        )

        assert partial.general == default_settings().general
        assert partial.assets == default_settings().assets
        assert partial.data is None


class TestSettingsToSections:
    def test_partial_settings_only_serializes_present_sections(self):
        partial = PartialSettings(labeling=labeling_settings().labeling)

        sections = settings_to_sections(partial)

        assert set(sections) == {"labeling"}
        assert (
            sections["labeling"]["external"]["providers"][0]["provider"] == "OPENROUTER"
        )

    @pytest.mark.parametrize(
        "factory", [default_settings, custom_settings, labeling_settings]
    )
    def test_round_trip(self, factory):
        sections = settings_to_sections(factory())

        assert set(sections) == set(SECTION_KEYS)
        stored = {
            k: deserialize_section(serialize_section(v)) for k, v in sections.items()
        }
        assert_same_settings(sections_to_settings(stored, "x"), factory())

    def test_enums_are_serialized_as_values(self):
        settings = default_settings()
        settings.general.editMode = EditMode.DRAFT

        sections = settings_to_sections(settings)

        assert sections["general"]["editMode"] == "DRAFT"
        assert sections["data"]["autoRefresh"]["mode"] == "NO_2FA"

    def test_section_keys_match_section_types(self):
        assert set(SECTION_TYPES) == set(SECTION_KEYS)


class TestParseTimestamp:
    def test_parses_aware_iso_string(self):
        assert parse_timestamp("2026-03-01T10:00:00+01:00") == datetime.fromisoformat(
            "2026-03-01T10:00:00+01:00"
        )

    def test_naive_string_gets_local_timezone(self):
        parsed = parse_timestamp("2026-03-01T10:00:00")

        assert parsed.tzinfo is not None
        assert parsed.replace(tzinfo=None) == datetime(2026, 3, 1, 10, 0, 0)

    def test_aware_datetime_is_kept(self):
        value = datetime(2026, 3, 1, 10, 0, tzinfo=timezone.utc)

        assert parse_timestamp(value) == value

    def test_naive_datetime_gets_local_timezone(self):
        parsed = parse_timestamp(datetime(2026, 3, 1, 10, 0))

        assert parsed.tzinfo is not None

    @pytest.mark.parametrize("value", [None, "", "garbage", 123, ["2026-01-01"]])
    def test_invalid_values_return_none(self, value):
        assert parse_timestamp(value) is None
