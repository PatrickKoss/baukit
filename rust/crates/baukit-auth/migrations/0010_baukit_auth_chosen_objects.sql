-- Reference schema for API tokens that are limited to chosen objects, which baukit-auth's
-- PostgresApiTokenStore reads.
--
-- Copy it after 0001_baukit_auth_api_tokens.sql. The table of connected OAuth clients has the column
-- since 0007_baukit_auth_client_grants.sql.
--
-- resources holds the ids of the chosen objects by type, such as {"notebook": ["<uuid>"]}. {} is no
-- limit, so a token from before this migration reaches what it reached. Write the column only as a whole:
-- without its last type a token reaches every object again. The service refuses a token whose value has any
-- other form.

SET lock_timeout = '5s';
SET statement_timeout = '1min';

ALTER TABLE IF EXISTS api_tokens
    ADD COLUMN IF NOT EXISTS resources JSONB NOT NULL DEFAULT '{}'
    CHECK (jsonb_typeof(resources) = 'object');
