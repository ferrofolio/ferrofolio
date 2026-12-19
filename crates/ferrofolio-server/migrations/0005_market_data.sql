-- Market data: instruments shared across portfolios, daily quotes per
-- provider, sync bookkeeping and ECB reference rates.

CREATE TABLE instruments (
    id                TEXT PRIMARY KEY NOT NULL,
    -- The ISIN, or `CRYPTO:<code>` / `SYMBOL:<ticker>` for instruments without one.
    key               TEXT NOT NULL UNIQUE,
    isin              TEXT,
    symbol            TEXT,
    kind              TEXT NOT NULL DEFAULT 'security' CHECK (kind IN ('security', 'crypto')),
    name              TEXT,
    -- JSON object: provider id → that provider's symbol, e.g. {"yahoo":"VWCE.DE"}.
    provider_symbols  TEXT NOT NULL DEFAULT '{}',
    created_at        TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE TABLE quotes (
    instrument_id  TEXT NOT NULL REFERENCES instruments (id) ON DELETE CASCADE,
    day            TEXT NOT NULL,                        -- YYYY-MM-DD
    source         TEXT NOT NULL,                        -- provider id
    close          TEXT NOT NULL,                        -- decimal string, per unit
    currency       TEXT NOT NULL,
    time           TEXT NOT NULL,                        -- RFC 3339, when the venue set the price
    open           TEXT,
    high           TEXT,
    low            TEXT,
    volume         TEXT,
    fetched_at     TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    PRIMARY KEY (instrument_id, day, source)
);
CREATE INDEX quotes_latest ON quotes (instrument_id, day DESC);

CREATE TABLE quote_sync_state (
    instrument_id   TEXT PRIMARY KEY NOT NULL REFERENCES instruments (id) ON DELETE CASCADE,
    last_attempt    TEXT,
    last_success    TEXT,
    history_loaded  INTEGER NOT NULL DEFAULT 0,
    errors          INTEGER NOT NULL DEFAULT 0,             -- failures in a row
    last_error      TEXT,
    last_source     TEXT
);

-- 1 EUR = rate units of currency on day.
CREATE TABLE fx_rates (
    day       TEXT NOT NULL,
    currency  TEXT NOT NULL,
    rate      TEXT NOT NULL,
    source    TEXT NOT NULL DEFAULT 'ecb',
    PRIMARY KEY (day, currency)
);

ALTER TABLE holdings ADD COLUMN instrument_id TEXT REFERENCES instruments (id) ON DELETE SET NULL;
ALTER TABLE holdings ADD COLUMN price_mode TEXT NOT NULL DEFAULT 'auto' CHECK (price_mode IN ('auto', 'manual'));
CREATE INDEX holdings_instrument ON holdings (instrument_id);

-- Existing positions with an ISIN get their instrument.
INSERT OR IGNORE INTO instruments (id, key, isin, name)
SELECT lower(hex(randomblob(16))), isin, isin, MIN(name)
FROM holdings WHERE isin IS NOT NULL GROUP BY isin;
UPDATE holdings SET instrument_id = (SELECT i.id FROM instruments i WHERE i.key = holdings.isin)
WHERE isin IS NOT NULL;
