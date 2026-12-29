-- Reference schema for the daily write limits of API tokens and connected OAuth clients, which
-- baukit-auth's Caller::recheck counts and enforces.
--
-- Copy it after 0001_baukit_auth_api_tokens.sql and 0007_baukit_auth_client_grants.sql. It leaves out a
-- table that the product does not have. A product that adds the second table later applies this file
-- once more after it.
--
-- NULL is no limit. credential_id is the id of a row in api_tokens or client_grants. day is a day in
-- UTC. The daily purge deletes a row after 30 days.
--
-- Baukit does not own the owner table and cannot name it here. Join ownership in a product migration
-- so erasing an owner erases their counts:
--
--     ALTER TABLE credential_usage
--         ADD CONSTRAINT credential_usage_owner_fk
--         FOREIGN KEY (owner_id) REFERENCES <owner table> (id) ON DELETE CASCADE NOT VALID;
--     ALTER TABLE credential_usage VALIDATE CONSTRAINT credential_usage_owner_fk;

SET lock_timeout = '5s';
SET statement_timeout = '1min';

ALTER TABLE IF EXISTS api_tokens
    ADD COLUMN IF NOT EXISTS write_limit_per_day BIGINT
    CHECK (write_limit_per_day BETWEEN 1 AND 4294967295);

ALTER TABLE IF EXISTS client_grants
    ADD COLUMN IF NOT EXISTS write_limit_per_day BIGINT
    CHECK (write_limit_per_day BETWEEN 1 AND 4294967295);

CREATE TABLE IF NOT EXISTS credential_usage (
    owner_id UUID NOT NULL,
    credential_id UUID NOT NULL,
    day DATE NOT NULL,
    writes BIGINT NOT NULL DEFAULT 0 CHECK (writes >= 0),
    PRIMARY KEY (owner_id, credential_id, day)
);

COMMENT ON TABLE credential_usage IS
    'How often each API token and OAuth client wrote on a day, counted by baukit-auth::access::Caller::recheck';

CREATE INDEX IF NOT EXISTS credential_usage_day_idx ON credential_usage (day);
