from typing import Optional
from uuid import UUID

from domain.entity import (
    Entity,
    EntityOrigin,
    EntityType,
    Feature,
    TransactionKind,
)
from domain.external_integration import ExternalIntegrationId
from domain.global_position import ProductType
from domain.native_entity import (
    PinChannel,
    PinDetails,
    CredentialType,
    EntitySetupLoginType,
    EntitySessionCategory,
    NativeFinancialEntity,
    NativeCryptoWalletEntity,
    NativeCryptoExchangeEntity,
)

TRADE_REPUBLIC = NativeFinancialEntity(
    id=UUID("e0000000-0000-0000-0000-000000000003"),
    name="Trade Republic",
    natural_id="TRBKDEBB",
    type=EntityType.FINANCIAL_INSTITUTION,
    origin=EntityOrigin.NATIVE,
    features=[Feature.POSITION, Feature.TRANSACTIONS, Feature.AUTO_CONTRIBUTIONS],
    transaction_kinds=[TransactionKind.ACCOUNT, TransactionKind.INVESTMENT],
    products=[
        ProductType.ACCOUNT,
        ProductType.STOCK_ETF,
        ProductType.FUND,
        ProductType.CRYPTO,
    ],
    setup_login_type=EntitySetupLoginType.MANUAL,
    session_category=EntitySessionCategory.SHORT,
    pin=PinDetails(positions=4, channel=PinChannel.SMS),
    credentials_template={
        "phone": CredentialType.PHONE,
        "password": CredentialType.PIN,
        "awsWafToken": CredentialType.INTERNAL_TEMP,
    },
    icon_url=None,
)


def _create_crypto_entity(
    num: int,
    name: str,
    features: list[Feature] = [Feature.POSITION],
    required_external_integrations: list[ExternalIntegrationId] = [],
    allows_hd_wallet: bool = False,
) -> NativeCryptoWalletEntity:
    return NativeCryptoWalletEntity(
        id=UUID(f"c0000000-0000-0000-0000-000000000{num:03d}"),
        name=name,
        natural_id=None,
        type=EntityType.CRYPTO_WALLET,
        origin=EntityOrigin.NATIVE,
        features=features,
        required_external_integrations=required_external_integrations,
        icon_url=None,
        allows_hd_wallet=allows_hd_wallet,
    )


BITCOIN = _create_crypto_entity(1, "Bitcoin", allows_hd_wallet=True)
ETHEREUM = _create_crypto_entity(2, "Ethereum")
LITECOIN = _create_crypto_entity(3, "Litecoin", allows_hd_wallet=True)
TRON = _create_crypto_entity(4, "Tron")
BSC = _create_crypto_entity(
    5,
    "Binance Smart Chain",
)
ZERION = _create_crypto_entity(
    6, "Zerion", required_external_integrations=[ExternalIntegrationId.ZERION]
)

BINANCE = NativeCryptoExchangeEntity(
    id=UUID("ce000000-0000-0000-0000-000000000001"),
    name="Binance",
    natural_id=None,
    type=EntityType.CRYPTO_EXCHANGE,
    origin=EntityOrigin.NATIVE,
    features=[Feature.POSITION, Feature.TRANSACTIONS],
    products=[ProductType.CRYPTO, ProductType.DERIVATIVE],
    setup_login_type=EntitySetupLoginType.AUTOMATED,
    session_category=EntitySessionCategory.UNDEFINED,
    credentials_template={
        "apiKey": CredentialType.API_TOKEN,
        "secretKey": CredentialType.API_TOKEN,
    },
    icon_url=None,
)

COMMODITIES = Entity(
    id=UUID("ccccdddd-0000-0000-0000-000000000000"),
    name="Commodity Source",
    natural_id=None,
    type=EntityType.COMMODITY,
    origin=EntityOrigin.INTERNAL,
    icon_url=None,
)

NATIVE_ENTITIES = [
    TRADE_REPUBLIC,
    BITCOIN,
    ETHEREUM,
    LITECOIN,
    TRON,
    BSC,
    ZERION,
    BINANCE,
    COMMODITIES,
]


def get_native_by_id(
    entity_id: UUID, *entity_types: EntityType
) -> Optional[NativeFinancialEntity | NativeCryptoWalletEntity]:
    return next(
        (e for e in NATIVE_ENTITIES if entity_id == e.id and e.type in entity_types),
        None,
    )
