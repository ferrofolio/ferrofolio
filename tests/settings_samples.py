from copy import deepcopy

from domain.settings import (
    AIImportConfig,
    AIProviderEntry,
    AutoRefresh,
    AutoRefreshEntityEntry,
    AutoRefreshMaxOutdatedTime,
    AutoRefreshMode,
    EditMode,
    ExternalLabelingConfig,
    ExternalLabelingExamplesConfig,
    ImportConfig,
    LabelingConfig,
    Settings,
)
from domain.transactions import LabelOrigin
from infrastructure.config.base_config import BASE_CONFIG

SECTION_KEYS = ("general", "data", "importing", "assets", "labeling", "ai")


def _base() -> Settings:
    return deepcopy(BASE_CONFIG)


def default_settings() -> Settings:
    return _base()


def custom_settings() -> Settings:
    settings = _base()
    settings.general.defaultCurrency = "USD"
    settings.general.defaultCommodityWeightUnit = "TROY_OUNCE"
    settings.general.editMode = EditMode.DRAFT
    settings.data.autoRefresh = AutoRefresh(
        mode=AutoRefreshMode.OFF,
        max_outdated=AutoRefreshMaxOutdatedTime.WEEK,
        entities=[
            AutoRefreshEntityEntry(id="e0000000-0000-0000-0000-000000000001"),
            AutoRefreshEntityEntry(id="e0000000-0000-0000-0000-000000000002"),
        ],
    )
    settings.importing = ImportConfig(
        ai=AIImportConfig(
            providers=[AIProviderEntry(provider="OPENAI", model="gpt-5-mini")],
            instructions="Dates are day first.",
        )
    )
    settings.assets.crypto.stablecoins = ["USDC", "EURC", "PUSD"]
    settings.assets.crypto.hideUnknownTokens = True
    return settings


def labeling_settings() -> Settings:
    settings = _base()
    settings.general.editMode = EditMode.DRAFT
    settings.labeling = LabelingConfig(
        external=ExternalLabelingConfig(
            enabled=True,
            providers=[
                AIProviderEntry(
                    provider="OPENROUTER",
                    model="openai/gpt-5-mini",
                    upstreamProvider="openai",
                )
            ],
            autoRun=False,
            minConfidence=85,
            maxPerRun=150,
            examples=ExternalLabelingExamplesConfig(
                enabled=True, count=35, origins=[LabelOrigin.MANUAL]
            ),
            instructions="Groceries are always needs.\nRent goes to housing.",
        )
    )
    return settings


def assert_same_settings(actual: Settings, expected: Settings):
    for key in SECTION_KEYS:
        assert getattr(actual, key) == getattr(expected, key), key
