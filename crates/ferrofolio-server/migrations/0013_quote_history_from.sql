-- First day the price history was loaded from. Unset for histories loaded
-- before this column existed: those cover the configured number of days.
ALTER TABLE quote_sync_state ADD COLUMN history_from TEXT;
