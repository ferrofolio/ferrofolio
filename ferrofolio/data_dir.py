# SPDX-License-Identifier: AGPL-3.0-only
"""The default data directory: `Ferrofolio` in the platform's user data location.

The Rust server resolves the default the same way (`crates/server/src/user_data.rs`)
and passes it on, so behind it this module only runs when Python is started on its
own.
"""

from pathlib import Path

import appdirs

APP_NAME = "Ferrofolio"


def default_data_dir() -> Path:
    return Path(appdirs.user_data_dir(APP_NAME, False))
