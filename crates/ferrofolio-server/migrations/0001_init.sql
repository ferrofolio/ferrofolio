-- Users, login credentials, portfolios and sharing.
-- Domain tables (accounts, reserves, transactions, ...) follow in M1.

CREATE TABLE users (
    id            TEXT PRIMARY KEY NOT NULL,           -- UUIDv7
    username      TEXT NOT NULL UNIQUE COLLATE NOCASE,
    display_name  TEXT NOT NULL,
    is_admin      INTEGER NOT NULL DEFAULT 0,
    status        TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'invited', 'disabled')),
    created_at    TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

-- One row per way a user can sign in.
CREATE TABLE credentials (
    id             TEXT PRIMARY KEY NOT NULL,
    user_id        TEXT NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    kind           TEXT NOT NULL CHECK (kind IN ('password', 'passkey', 'oidc')),
    password_hash  TEXT,                                -- argon2id, kind = 'password'
    passkey        TEXT,                                -- serialised WebAuthn credential, kind = 'passkey'
    oidc_issuer    TEXT,                                -- kind = 'oidc'
    oidc_subject   TEXT,
    label          TEXT,
    created_at     TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    last_used_at   TEXT,
    CHECK (kind <> 'password' OR password_hash IS NOT NULL),
    CHECK (kind <> 'passkey'  OR passkey IS NOT NULL),
    CHECK (kind <> 'oidc'     OR (oidc_issuer IS NOT NULL AND oidc_subject IS NOT NULL))
);
CREATE UNIQUE INDEX credentials_oidc ON credentials (oidc_issuer, oidc_subject) WHERE kind = 'oidc';
CREATE INDEX credentials_user ON credentials (user_id);

CREATE TABLE portfolios (
    id             TEXT PRIMARY KEY NOT NULL,
    name           TEXT NOT NULL,
    base_currency  TEXT NOT NULL DEFAULT 'EUR',
    created_at     TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

-- Sharing. Exactly one owner per portfolio is enforced by the partial index.
CREATE TABLE portfolio_members (
    portfolio_id  TEXT NOT NULL REFERENCES portfolios (id) ON DELETE CASCADE,
    user_id       TEXT NOT NULL REFERENCES users (id) ON DELETE RESTRICT,
    role          TEXT NOT NULL CHECK (role IN ('owner', 'editor', 'viewer')),
    invited_by    TEXT REFERENCES users (id) ON DELETE SET NULL,
    created_at    TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    PRIMARY KEY (portfolio_id, user_id)
);
CREATE UNIQUE INDEX portfolio_single_owner ON portfolio_members (portfolio_id) WHERE role = 'owner';
CREATE INDEX portfolio_members_user ON portfolio_members (user_id);
