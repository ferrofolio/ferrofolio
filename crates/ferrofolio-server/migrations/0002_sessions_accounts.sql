-- Sessions, invitations, accounts, balance snapshots and reserves.

-- Login sessions. Only a SHA-256 hash of the token is stored.
CREATE TABLE sessions (
    token_hash    TEXT PRIMARY KEY NOT NULL,
    user_id       TEXT NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    created_at    INTEGER NOT NULL,                     -- unix seconds
    last_seen_at  INTEGER NOT NULL,
    expires_at    INTEGER NOT NULL,
    user_agent    TEXT
);
CREATE INDEX sessions_user ON sessions (user_id);

-- Sign-up invitations. Only a SHA-256 hash of the token is stored.
CREATE TABLE invitations (
    id          TEXT PRIMARY KEY NOT NULL,
    token_hash  TEXT NOT NULL UNIQUE,
    created_by  TEXT REFERENCES users (id) ON DELETE SET NULL,
    admin       INTEGER NOT NULL DEFAULT 0,
    note        TEXT,
    expires_at  INTEGER NOT NULL,
    used_by     TEXT REFERENCES users (id) ON DELETE SET NULL,
    used_at     INTEGER,
    created_at  INTEGER NOT NULL
);

CREATE TABLE accounts (
    id            TEXT PRIMARY KEY NOT NULL,
    portfolio_id  TEXT NOT NULL REFERENCES portfolios (id) ON DELETE CASCADE,
    name          TEXT NOT NULL,
    kind          TEXT NOT NULL CHECK (kind IN ('checking', 'savings', 'fixed_term', 'brokerage', 'credit_card', 'cash', 'other')),
    currency      TEXT NOT NULL,
    institution   TEXT,
    iban          TEXT,
    archived      INTEGER NOT NULL DEFAULT 0,
    created_at    TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
CREATE INDEX accounts_portfolio ON accounts (portfolio_id);

-- End-of-day balance per account and day. Amounts are decimal strings.
CREATE TABLE balances (
    id          TEXT PRIMARY KEY NOT NULL,
    account_id  TEXT NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    as_of       TEXT NOT NULL,                           -- YYYY-MM-DD
    amount      TEXT NOT NULL,
    source      TEXT NOT NULL DEFAULT 'manual',
    created_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    UNIQUE (account_id, as_of)
);

CREATE TABLE reserves (
    id               TEXT PRIMARY KEY NOT NULL,
    portfolio_id     TEXT NOT NULL REFERENCES portfolios (id) ON DELETE CASCADE,
    name             TEXT NOT NULL,
    kind             TEXT NOT NULL CHECK (kind IN ('instant_access', 'fixed_term', 'cashflow', 'emergency', 'custom')),
    target_amount    TEXT,
    target_currency  TEXT,
    created_at       TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    CHECK ((target_amount IS NULL) = (target_currency IS NULL))
);
CREATE INDEX reserves_portfolio ON reserves (portfolio_id);

-- How an account's balance is split across reserves, in order.
CREATE TABLE allocations (
    account_id  TEXT NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    reserve_id  TEXT NOT NULL REFERENCES reserves (id) ON DELETE CASCADE,
    position    INTEGER NOT NULL,
    type        TEXT NOT NULL CHECK (type IN ('fixed', 'percent', 'remainder')),
    value       TEXT,
    PRIMARY KEY (account_id, reserve_id),
    CHECK ((type = 'remainder') = (value IS NULL))
);
CREATE INDEX allocations_reserve ON allocations (reserve_id);
