from dataclasses import asdict

from domain.native_entities import TRADE_REPUBLIC
from domain.native_entity import PinChannel


def test_sms_pin_entities_expose_sms_channel():
    assert TRADE_REPUBLIC.pin is not None
    assert TRADE_REPUBLIC.pin.channel == PinChannel.SMS
    assert TRADE_REPUBLIC.pin.positions == 4


def test_pin_details_asdict_includes_channel():
    payload = asdict(TRADE_REPUBLIC)
    assert payload["pin"]["channel"] == PinChannel.SMS
    assert payload["pin"]["positions"] == 4
    assert payload["pin"]["pattern"] is None
