-- Bank connections through Enable Banking and the accounts they feed.

CREATE TABLE bank_connections (
    id            TEXT PRIMARY KEY NOT NULL,
    portfolio_id  TEXT NOT NULL REFERENCES portfolios (id) ON DELETE CASCADE,
    provider      TEXT NOT NULL DEFAULT 'enable_banking',
    bank_name     TEXT NOT NULL,
    bank_country  TEXT NOT NULL,
    status        TEXT NOT NULL CHECK (status IN ('pending', 'active', 'expired', 'error')),
    -- Set while the user is at the bank; only a SHA-256 hash is stored.
    state_hash    TEXT UNIQUE,
    return_to     TEXT,
    session_id    TEXT,
    valid_until   INTEGER,                                -- unix seconds
    last_sync_at  INTEGER,
    -- No background reads before this (after the bank's rate limit).
    paused_until  INTEGER,
    last_error    TEXT,
    created_by    TEXT REFERENCES users (id) ON DELETE SET NULL,
    created_at    INTEGER NOT NULL
);
CREATE INDEX bank_connections_portfolio ON bank_connections (portfolio_id);

CREATE TABLE bank_accounts (
    id             TEXT PRIMARY KEY NOT NULL,
    connection_id  TEXT NOT NULL REFERENCES bank_connections (id) ON DELETE CASCADE,
    uid            TEXT NOT NULL,                        -- Enable Banking account uid
    account_id     TEXT NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    synced_until   TEXT,                                 -- YYYY-MM-DD, last booking day read
    UNIQUE (connection_id, uid)
);
CREATE INDEX bank_accounts_account ON bank_accounts (account_id);

-- Bookings from a bank keep the bank's id, so a second read adds nothing.
ALTER TABLE bookings ADD COLUMN external_id TEXT;
ALTER TABLE bookings ADD COLUMN counterparty TEXT;
CREATE UNIQUE INDEX bookings_external ON bookings (account_id, source, external_id)
    WHERE external_id IS NOT NULL;
