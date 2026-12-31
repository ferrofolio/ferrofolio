-- One stored form per kind of value: times are ISO 8601 text in UTC with
-- milliseconds, amounts are decimals without trailing zeros and ids are
-- hyphenated UUIDs.
--
-- Columns are replaced one by one: recreating bank_connections would
-- delete the linked bank accounts with the old table.

ALTER TABLE sessions ADD COLUMN created_at_iso TEXT NOT NULL DEFAULT '';
ALTER TABLE sessions ADD COLUMN last_seen_at_iso TEXT NOT NULL DEFAULT '';
ALTER TABLE sessions ADD COLUMN expires_at_iso TEXT NOT NULL DEFAULT '';
-- A very long session lifetime can reach past the last year with four digits.
UPDATE sessions SET
    created_at_iso = strftime('%Y-%m-%dT%H:%M:%fZ', created_at, 'unixepoch'),
    last_seen_at_iso = strftime('%Y-%m-%dT%H:%M:%fZ', last_seen_at, 'unixepoch'),
    expires_at_iso = strftime('%Y-%m-%dT%H:%M:%fZ', MIN(expires_at, 253402300799), 'unixepoch');
ALTER TABLE sessions DROP COLUMN created_at;
ALTER TABLE sessions DROP COLUMN last_seen_at;
ALTER TABLE sessions DROP COLUMN expires_at;
ALTER TABLE sessions RENAME COLUMN created_at_iso TO created_at;
ALTER TABLE sessions RENAME COLUMN last_seen_at_iso TO last_seen_at;
ALTER TABLE sessions RENAME COLUMN expires_at_iso TO expires_at;

ALTER TABLE invitations ADD COLUMN expires_at_iso TEXT NOT NULL DEFAULT '';
ALTER TABLE invitations ADD COLUMN used_at_iso TEXT;
ALTER TABLE invitations ADD COLUMN created_at_iso TEXT NOT NULL DEFAULT '';
UPDATE invitations SET
    expires_at_iso = strftime('%Y-%m-%dT%H:%M:%fZ', expires_at, 'unixepoch'),
    used_at_iso = strftime('%Y-%m-%dT%H:%M:%fZ', used_at, 'unixepoch'),
    created_at_iso = strftime('%Y-%m-%dT%H:%M:%fZ', created_at, 'unixepoch');
ALTER TABLE invitations DROP COLUMN expires_at;
ALTER TABLE invitations DROP COLUMN used_at;
ALTER TABLE invitations DROP COLUMN created_at;
ALTER TABLE invitations RENAME COLUMN expires_at_iso TO expires_at;
ALTER TABLE invitations RENAME COLUMN used_at_iso TO used_at;
ALTER TABLE invitations RENAME COLUMN created_at_iso TO created_at;

ALTER TABLE enable_banking_apps ADD COLUMN checked_at_iso TEXT NOT NULL DEFAULT '';
UPDATE enable_banking_apps SET checked_at_iso = strftime('%Y-%m-%dT%H:%M:%fZ', checked_at, 'unixepoch');
ALTER TABLE enable_banking_apps DROP COLUMN checked_at;
ALTER TABLE enable_banking_apps RENAME COLUMN checked_at_iso TO checked_at;

ALTER TABLE bank_connections ADD COLUMN valid_until_iso TEXT;
ALTER TABLE bank_connections ADD COLUMN last_sync_at_iso TEXT;
ALTER TABLE bank_connections ADD COLUMN paused_until_iso TEXT;
ALTER TABLE bank_connections ADD COLUMN created_at_iso TEXT NOT NULL DEFAULT '';
UPDATE bank_connections SET
    -- The bank names this time, so it can be any; without one it never expires.
    valid_until_iso = strftime('%Y-%m-%dT%H:%M:%fZ', MAX(0, MIN(valid_until, 253402300799)), 'unixepoch'),
    last_sync_at_iso = strftime('%Y-%m-%dT%H:%M:%fZ', last_sync_at, 'unixepoch'),
    paused_until_iso = strftime('%Y-%m-%dT%H:%M:%fZ', paused_until, 'unixepoch'),
    created_at_iso = strftime('%Y-%m-%dT%H:%M:%fZ', created_at, 'unixepoch');
ALTER TABLE bank_connections DROP COLUMN valid_until;
ALTER TABLE bank_connections DROP COLUMN last_sync_at;
ALTER TABLE bank_connections DROP COLUMN paused_until;
ALTER TABLE bank_connections DROP COLUMN created_at;
ALTER TABLE bank_connections RENAME COLUMN valid_until_iso TO valid_until;
ALTER TABLE bank_connections RENAME COLUMN last_sync_at_iso TO last_sync_at;
ALTER TABLE bank_connections RENAME COLUMN paused_until_iso TO paused_until;
ALTER TABLE bank_connections RENAME COLUMN created_at_iso TO created_at;

-- 0005 wrote instrument ids without hyphens. The server looks them up with
-- hyphens, so no position could be added to these instruments.
PRAGMA defer_foreign_keys = ON;
CREATE TABLE instrument_ids AS
SELECT id AS old, substr(id, 1, 8) || '-' || substr(id, 9, 4) || '-' || substr(id, 13, 4) || '-'
                  || substr(id, 17, 4) || '-' || substr(id, 21) AS new
FROM instruments WHERE length(id) = 32;
UPDATE instruments SET id = (SELECT new FROM instrument_ids WHERE old = id)
WHERE id IN (SELECT old FROM instrument_ids);
UPDATE holdings SET instrument_id = (SELECT new FROM instrument_ids WHERE old = instrument_id)
WHERE instrument_id IN (SELECT old FROM instrument_ids);
UPDATE quotes SET instrument_id = (SELECT new FROM instrument_ids WHERE old = instrument_id)
WHERE instrument_id IN (SELECT old FROM instrument_ids);
UPDATE quote_sync_state SET instrument_id = (SELECT new FROM instrument_ids WHERE old = instrument_id)
WHERE instrument_id IN (SELECT old FROM instrument_ids);
DROP TABLE instrument_ids;

UPDATE accounts SET interest_rate = rtrim(rtrim(interest_rate, '0'), '.') WHERE interest_rate LIKE '%.%0';
UPDATE balances SET amount = rtrim(rtrim(amount, '0'), '.') WHERE amount LIKE '%.%0';
UPDATE bookings SET amount = rtrim(rtrim(amount, '0'), '.') WHERE amount LIKE '%.%0';
UPDATE bookings SET taxes = rtrim(rtrim(taxes, '0'), '.') WHERE taxes LIKE '%.%0';
UPDATE holdings SET quantity = rtrim(rtrim(quantity, '0'), '.') WHERE quantity LIKE '%.%0';
UPDATE holdings SET cost_basis = rtrim(rtrim(cost_basis, '0'), '.') WHERE cost_basis LIKE '%.%0';
UPDATE holdings SET price = rtrim(rtrim(price, '0'), '.') WHERE price LIKE '%.%0';
UPDATE savings_plans SET amount = rtrim(rtrim(amount, '0'), '.') WHERE amount LIKE '%.%0';
UPDATE savings_goals SET target_amount = rtrim(rtrim(target_amount, '0'), '.') WHERE target_amount LIKE '%.%0';
UPDATE transactions SET quantity = rtrim(rtrim(quantity, '0'), '.') WHERE quantity LIKE '%.%0';
UPDATE transactions SET price = rtrim(rtrim(price, '0'), '.') WHERE price LIKE '%.%0';
UPDATE transactions SET amount = rtrim(rtrim(amount, '0'), '.') WHERE amount LIKE '%.%0';
UPDATE transactions SET fees = rtrim(rtrim(fees, '0'), '.') WHERE fees LIKE '%.%0';
UPDATE transactions SET taxes = rtrim(rtrim(taxes, '0'), '.') WHERE taxes LIKE '%.%0';
UPDATE quotes SET close = rtrim(rtrim(close, '0'), '.') WHERE close LIKE '%.%0';
UPDATE quotes SET open = rtrim(rtrim(open, '0'), '.') WHERE open LIKE '%.%0';
UPDATE quotes SET high = rtrim(rtrim(high, '0'), '.') WHERE high LIKE '%.%0';
UPDATE quotes SET low = rtrim(rtrim(low, '0'), '.') WHERE low LIKE '%.%0';
UPDATE quotes SET volume = rtrim(rtrim(volume, '0'), '.') WHERE volume LIKE '%.%0';
UPDATE fx_rates SET rate = rtrim(rtrim(rate, '0'), '.') WHERE rate LIKE '%.%0';

-- The web UI names opening positions in the user's language.
UPDATE transactions SET note = NULL WHERE source = 'opening' AND note = 'Anfangsbestand';
