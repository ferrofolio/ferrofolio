-- Interest on cash accounts and bookings (interest, deposits, withdrawals,
-- fees) on accounts.

ALTER TABLE accounts ADD COLUMN interest_rate TEXT;                -- percent a year
ALTER TABLE accounts ADD COLUMN interest_interval TEXT
    CHECK (interest_interval IN ('monthly', 'quarterly', 'half_yearly', 'yearly'));
ALTER TABLE accounts ADD COLUMN interest_auto INTEGER NOT NULL DEFAULT 0;
-- Automatic booking has booked every period that ends on or before this day.
ALTER TABLE accounts ADD COLUMN interest_booked_until TEXT;       -- YYYY-MM-DD

CREATE TABLE bookings (
    id          TEXT PRIMARY KEY NOT NULL,
    account_id  TEXT NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    kind        TEXT NOT NULL CHECK (kind IN ('interest', 'deposit', 'withdrawal', 'fee')),
    day         TEXT NOT NULL,                           -- YYYY-MM-DD
    amount      TEXT NOT NULL,                           -- positive, account currency
    taxes       TEXT,                                    -- interest only
    note        TEXT,
    source      TEXT NOT NULL DEFAULT 'manual',
    -- The booking changed the balance; deleting it undoes that.
    balance_applied INTEGER NOT NULL DEFAULT 0,
    -- Automatic booking: the days whose interest it credits.
    covers_from TEXT,                                    -- YYYY-MM-DD
    covers_to   TEXT,                                    -- YYYY-MM-DD
    created_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
CREATE INDEX bookings_account ON bookings (account_id, day);
