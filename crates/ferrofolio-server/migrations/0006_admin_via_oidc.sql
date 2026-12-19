-- Admin rights granted by FERROFOLIO_OIDC_ADMIN_GROUP, so they can be taken
-- back when the group membership ends without touching other grants.
ALTER TABLE users ADD COLUMN admin_via_oidc INTEGER NOT NULL DEFAULT 0;
