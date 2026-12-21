-- Imported transactions keep an id derived from the import, so importing
-- the same file again adds nothing.
ALTER TABLE transactions ADD COLUMN external_id TEXT;
CREATE UNIQUE INDEX transactions_external ON transactions (holding_id, external_id)
    WHERE external_id IS NOT NULL;
