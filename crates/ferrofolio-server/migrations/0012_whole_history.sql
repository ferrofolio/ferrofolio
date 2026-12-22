-- Set once everything the bank has was read. Banks only allow that shortly
-- after the login, so until then each renewed consent tries it again.
ALTER TABLE bank_accounts ADD COLUMN history_complete INTEGER NOT NULL DEFAULT 0;
