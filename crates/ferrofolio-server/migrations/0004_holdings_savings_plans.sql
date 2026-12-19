-- Positions in securities accounts and savings plans.

CREATE TABLE holdings (
    id           TEXT PRIMARY KEY NOT NULL,
    account_id   TEXT NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    name         TEXT NOT NULL,
    isin         TEXT,
    symbol       TEXT,
    asset_class  TEXT NOT NULL CHECK (asset_class IN ('etf', 'stock', 'fund', 'bond', 'crypto', 'commodity', 'other')),
    quantity     TEXT NOT NULL,                          -- decimal string
    cost_basis   TEXT,                                   -- total purchase cost, account currency
    price        TEXT,                                   -- per unit, account currency
    price_as_of  TEXT,                                   -- YYYY-MM-DD
    source       TEXT NOT NULL DEFAULT 'manual',
    created_at   TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
CREATE INDEX holdings_account ON holdings (account_id);
CREATE UNIQUE INDEX holdings_account_isin ON holdings (account_id, isin) WHERE isin IS NOT NULL;

CREATE TABLE savings_plans (
    id            TEXT PRIMARY KEY NOT NULL,
    account_id    TEXT NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    holding_id    TEXT REFERENCES holdings (id) ON DELETE SET NULL,
    name          TEXT NOT NULL,
    isin          TEXT,
    amount        TEXT NOT NULL,                         -- account currency
    interval      TEXT NOT NULL CHECK (interval IN ('weekly', 'biweekly', 'monthly', 'every_two_months', 'quarterly', 'half_yearly', 'yearly')),
    day_of_month  INTEGER NOT NULL DEFAULT 1 CHECK (day_of_month BETWEEN 1 AND 28),
    start_date    TEXT NOT NULL,                         -- YYYY-MM-DD, anchors the schedule
    active        INTEGER NOT NULL DEFAULT 1,
    created_at    TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
CREATE INDEX savings_plans_account ON savings_plans (account_id);
