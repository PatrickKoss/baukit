-- The renewals of provider tokens that `PostgresRenewalStore` keeps. A row exists while a renewal
-- runs, while the next one has to wait, and after the provider refused the tokens for good.

SET lock_timeout = '5s';
SET statement_timeout = '1min';

CREATE TABLE IF NOT EXISTS baukit_token_renewals (
    owner_id uuid NOT NULL,
    scope_id uuid NOT NULL,
    claim_id uuid,
    claimed_until timestamptz,
    tokens_digest bytea CHECK (octet_length(tokens_digest) = 32),
    attempts bigint NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    retry_at timestamptz,
    refused boolean NOT NULL DEFAULT false,
    PRIMARY KEY (owner_id, scope_id),
    CONSTRAINT baukit_token_renewals_claim CHECK ((claim_id IS NULL) = (claimed_until IS NULL)),
    CONSTRAINT baukit_token_renewals_asked
        CHECK ((tokens_digest IS NULL) = (attempts = 0) AND (tokens_digest IS NULL) = (retry_at IS NULL)),
    CONSTRAINT baukit_token_renewals_refused CHECK (NOT refused OR tokens_digest IS NOT NULL)
);
