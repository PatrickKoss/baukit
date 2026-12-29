-- Reference schema for the daily limits of writes and spending of API tokens and connected OAuth
-- clients, which baukit-auth's Caller::recheck and Caller::reserve_spend count and enforce.
--
-- Copy it after 0001_baukit_auth_api_tokens.sql and 0007_baukit_auth_client_grants.sql. It leaves out a
-- table that the product does not have. A product that adds the second table later applies this file
-- once more after it.
--
-- NULL is no limit. credential_id is the id of a row in api_tokens or client_grants. day is a day in
-- UTC. The daily purge deletes a count and a hold after 30 days. operation_id is the product's id of
-- the operation that spends, and returned_at is set when its units went back to the day.
--
-- Baukit does not own the owner table and cannot name it here. Join ownership in a product migration
-- so erasing an owner erases their counts and holds:
--
--     ALTER TABLE credential_usage
--         ADD CONSTRAINT credential_usage_owner_fk
--         FOREIGN KEY (owner_id) REFERENCES <owner table> (id) ON DELETE CASCADE NOT VALID;
--     ALTER TABLE credential_usage VALIDATE CONSTRAINT credential_usage_owner_fk;
--
-- and the same for spend_holds.

SET lock_timeout = '5s';
SET statement_timeout = '1min';

ALTER TABLE IF EXISTS api_tokens
    ADD COLUMN IF NOT EXISTS write_limit_per_day BIGINT
    CHECK (write_limit_per_day BETWEEN 1 AND 4294967295),
    ADD COLUMN IF NOT EXISTS spend_limit_per_day BIGINT
    CHECK (spend_limit_per_day BETWEEN 1 AND 4294967295);

ALTER TABLE IF EXISTS client_grants
    ADD COLUMN IF NOT EXISTS write_limit_per_day BIGINT
    CHECK (write_limit_per_day BETWEEN 1 AND 4294967295),
    ADD COLUMN IF NOT EXISTS spend_limit_per_day BIGINT
    CHECK (spend_limit_per_day BETWEEN 1 AND 4294967295);

CREATE TABLE IF NOT EXISTS credential_usage (
    owner_id UUID NOT NULL,
    credential_id UUID NOT NULL,
    day DATE NOT NULL,
    writes BIGINT NOT NULL DEFAULT 0 CHECK (writes >= 0),
    spent BIGINT NOT NULL DEFAULT 0 CHECK (spent >= 0),
    PRIMARY KEY (owner_id, credential_id, day)
);

COMMENT ON TABLE credential_usage IS
    'What each API token and OAuth client wrote and spent on a day, counted by baukit-auth::access::Caller';

CREATE INDEX IF NOT EXISTS credential_usage_day_idx ON credential_usage (day);

CREATE TABLE IF NOT EXISTS spend_holds (
    owner_id UUID NOT NULL,
    operation_id UUID NOT NULL,
    credential_id UUID NOT NULL,
    day DATE NOT NULL,
    units BIGINT NOT NULL CHECK (units BETWEEN 1 AND 4294967295),
    returned_at TIMESTAMPTZ,
    PRIMARY KEY (owner_id, operation_id)
);

COMMENT ON TABLE spend_holds IS
    'The units that one operation counted in credential_usage.spent, so they are returned at most once';

CREATE INDEX IF NOT EXISTS spend_holds_day_idx ON spend_holds (day);
