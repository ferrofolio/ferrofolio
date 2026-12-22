-- Set once the balances of the days before the first sync were worked out
-- from the bookings: a day deleted after that stays deleted.
ALTER TABLE bank_accounts ADD COLUMN history_done INTEGER NOT NULL DEFAULT 0;
