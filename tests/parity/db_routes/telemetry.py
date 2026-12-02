# SPDX-License-Identifier: AGPL-3.0-only
"""The telemetry consent: GET /api/v1/telemetry/consent.

The consent is not in the user's database but in `telemetry.json` in the data
directory, which the route reads on every request and writes when it is missing,
unreadable or has no install id. Each case names a version of the file in its
query, which the route ignores: the recording writes that version before the
request, and so does the Rust test. `context` holds every version, as text, or
`null` for no file. Python writes a new install id with `uuid.uuid4()`, which the
recording fixes; Rust leaves every request that writes the file to Python.
"""

import tempfile
from pathlib import Path
from uuid import UUID

from db_routes.harness import EMPTY, Slice, case

import infrastructure.telemetry.file_telemetry_consent as consent_module
from application.use_cases.get_telemetry_consent import GetTelemetryConsentImpl
from infrastructure.controller.routes.get_telemetry_consent import (
    get_telemetry_consent,
)
from infrastructure.telemetry.file_telemetry_consent import (
    FILE_NAME,
    FileTelemetryConsent,
)
from quart import request


PATH = "/api/v1/telemetry/consent"
INSTALL_ID = "2f1e6c0a-9b8d-4c7e-8f6a-5b4c3d2e1f00"
NEW_INSTALL_ID = UUID("00000000-0000-4000-8000-0000000000aa")


def _file(**fields):
    import json

    return json.dumps(fields, indent=2)


# The versions of telemetry.json; None is no file.
FILES = {
    "missing": None,
    "on": _file(
        error_reporting=True,
        install_id=INSTALL_ID,
        updated_at="2026-05-01T10:00:00+02:00",
    ),
    "off": _file(error_reporting=False, install_id=INSTALL_ID, updated_at=None),
    "a flag in words": _file(error_reporting="no", install_id=INSTALL_ID),
    "a flag of zero": _file(error_reporting=0, install_id=INSTALL_ID),
    "an empty list as flag": _file(error_reporting=[], install_id=INSTALL_ID),
    "an object as flag": _file(error_reporting={"a": 1}, install_id=INSTALL_ID),
    "a null flag": _file(error_reporting=None, install_id=INSTALL_ID),
    "no flag": _file(install_id=INSTALL_ID),
    "an id in braces and upper case": _file(
        error_reporting=True, install_id="{" + INSTALL_ID.upper() + "}"
    ),
    "an id with a prefix": _file(install_id="urn:uuid:" + INSTALL_ID),
    "an id without hyphens": _file(install_id=INSTALL_ID.replace("-", "")),
    "an invalid id": _file(install_id="nope"),
    "a numeric id": _file(install_id=5),
    "an empty id": _file(error_reporting=True, install_id=""),
    "no id": _file(error_reporting=True),
    "a naive update time": _file(
        install_id=INSTALL_ID, updated_at="2026-05-01T10:00:00"
    ),
    "a compact update time": _file(install_id=INSTALL_ID, updated_at="20260501T1000"),
    "an empty update time": _file(install_id=INSTALL_ID, updated_at=""),
    "an invalid update time": _file(install_id=INSTALL_ID, updated_at="yesterday"),
    "a numeric update time": _file(install_id=INSTALL_ID, updated_at=5),
    "other keys": _file(install_id=INSTALL_ID, error_reporting=True, extra=[1, 2]),
    "repeated keys": '{"error_reporting": false, "install_id": "'
    + INSTALL_ID
    + '", "error_reporting": true}',
    "not JSON": "{",
    "empty": "",
    "a list": "[]",
    "an empty object": "{}",
    "null": "null",
    "a byte order mark": "﻿" + _file(install_id=INSTALL_ID),
    "a flag Python's json reads but JSON has not": '{"error_reporting": NaN, '
    '"install_id": "' + INSTALL_ID + '"}',
}


def register(app, client):
    directory = Path(tempfile.mkdtemp(prefix="ferrofolio-telemetry-"))
    use_case = GetTelemetryConsentImpl(FileTelemetryConsent(directory))

    @app.route(PATH, methods=["GET"])
    async def telemetry_consent_route():
        content = FILES[request.args["file"]]
        path = directory / FILE_NAME
        if content is None:
            path.unlink(missing_ok=True)
        else:
            path.write_text(content, encoding="utf-8")
        original = consent_module.uuid4
        consent_module.uuid4 = lambda: NEW_INSTALL_ID
        try:
            return await get_telemetry_consent(use_case)
        finally:
            consent_module.uuid4 = original


# The versions Rust reads as Python does; it passes the others on.
READ = {
    "on",
    "off",
    "a flag in words",
    "a flag of zero",
    "an empty list as flag",
    "an object as flag",
    "a null flag",
    "no flag",
    "an id in braces and upper case",
    "an id with a prefix",
    "an id without hyphens",
    "a naive update time",
    "a compact update time",
    "an empty update time",
    "other keys",
    "repeated keys",
}


def cases():
    from urllib.parse import quote

    entries = []
    for name in FILES:
        query = "file=" + quote(name)
        if name in READ:
            entries.append(case(name, "empty", PATH, query=query))
        else:
            entries.append(
                case(
                    name,
                    "empty",
                    PATH,
                    query=query,
                    compare="forwarded",
                    passed_on=True,
                )
            )
    query = "file=on"
    entries += [
        case(
            "no session while unlocked",
            "empty",
            PATH,
            query=query,
            session="none",
            compare="forwarded",
        ),
        case(
            "unknown session while unlocked",
            "empty",
            PATH,
            query=query,
            session="unknown",
            compare="forwarded",
        ),
        case(
            "locked",
            "empty",
            PATH,
            query=query,
            session="none",
            unlocked=False,
            compare="forwarded",
        ),
        case(
            "locked with an ended session",
            "empty",
            PATH,
            query=query,
            session="unknown",
            unlocked=False,
            compare="forwarded",
        ),
    ]
    return entries


SLICE = Slice(
    "telemetry",
    (EMPTY,),
    register=register,
    cases=cases,
    context={"files": FILES},
)
