-- Buys, sells and dividends of a position. When a position has any, its
-- quantity and cost basis are derived from them (average cost).

CREATE TABLE transactions (
    id          TEXT PRIMARY KEY NOT NULL,
    holding_id  TEXT NOT NULL REFERENCES holdings (id) ON DELETE CASCADE,
    kind        TEXT NOT NULL CHECK (kind IN ('buy', 'sell', 'dividend')),
    day         TEXT NOT NULL,                           -- YYYY-MM-DD
    quantity    TEXT,                                    -- buy and sell
    price       TEXT,                                    -- per unit, account currency
    amount      TEXT NOT NULL,                           -- gross total, account currency
    fees        TEXT,
    taxes       TEXT,
    note        TEXT,
    source      TEXT NOT NULL DEFAULT 'manual',
    created_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
CREATE INDEX transactions_holding ON transactions (holding_id, day);
