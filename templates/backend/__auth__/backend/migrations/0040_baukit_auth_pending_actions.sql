-- Reference schema for the actions of API tokens and connected OAuth clients that wait until the user
-- approves them, stored by baukit-auth's PostgresPendingActionStore.
--
-- Copy it after 0001_baukit_auth_api_tokens.sql and 0007_baukit_auth_client_grants.sql. It leaves out a
-- credential table that the product does not have. A product that adds the second table later applies
-- this file once more after it.
--
-- ask_first lists the permissions of the credential that need the user's approval for each use. It
-- starts empty, so a credential from before this migration does what the user allowed it.
--
-- payload is what the product needs to run the action, and the statement that decides removes it. The
-- daily purge cancels a row whose expiry has passed and deletes a decided row after 30 days.
-- object_hash is a SHA-256 digest of the object that the action is about. A new question about it
-- cancels the older one.
-- send_claimed_at is set once, before the job of an approved action sends it. refused_at and refusal say
-- that the job did not send it, and why.
--
-- Baukit does not own the owner table and cannot name it here. Join ownership in a product migration
-- so erasing an owner erases their actions:
--
--     ALTER TABLE pending_actions
--         ADD CONSTRAINT pending_actions_owner_fk
--         FOREIGN KEY (owner_id) REFERENCES <owner table> (id) ON DELETE CASCADE NOT VALID;
--     ALTER TABLE pending_actions VALIDATE CONSTRAINT pending_actions_owner_fk;

SET lock_timeout = '5s';
SET statement_timeout = '1min';

ALTER TABLE IF EXISTS api_tokens
    ADD COLUMN IF NOT EXISTS ask_first TEXT[] NOT NULL DEFAULT '{}';

ALTER TABLE IF EXISTS client_grants
    ADD COLUMN IF NOT EXISTS ask_first TEXT[] NOT NULL DEFAULT '{}';

CREATE TABLE IF NOT EXISTS pending_actions (
    id UUID PRIMARY KEY,
    owner_id UUID NOT NULL,
    via_kind TEXT NOT NULL CHECK (via_kind IN ('oauth_client', 'api_token')),
    credential_id UUID NOT NULL,
    kind TEXT NOT NULL CHECK (octet_length(kind) BETWEEN 1 AND 64),
    permissions TEXT[] NOT NULL CHECK (cardinality(permissions) BETWEEN 1 AND 64),
    payload JSONB CHECK (octet_length(payload::text) <= 65536),
    payload_hash BYTEA NOT NULL CHECK (octet_length(payload_hash) = 32),
    object_hash BYTEA CHECK (octet_length(object_hash) = 32),
    created_at TIMESTAMPTZ NOT NULL,
    expires_at TIMESTAMPTZ NOT NULL,
    decided_at TIMESTAMPTZ,
    state TEXT NOT NULL CHECK (state IN ('pending', 'done', 'rejected', 'cancelled')),
    send_claimed_at TIMESTAMPTZ,
    refused_at TIMESTAMPTZ,
    refusal TEXT CHECK (octet_length(refusal) BETWEEN 1 AND 64),
    CHECK ((state = 'pending') = (decided_at IS NULL)),
    CHECK ((state = 'pending') = (payload IS NOT NULL)),
    CHECK ((refused_at IS NULL) = (refusal IS NULL)),
    CHECK (send_claimed_at IS NULL OR state = 'done'),
    CHECK (refused_at IS NULL OR send_claimed_at IS NOT NULL)
);

COMMENT ON TABLE pending_actions IS
    'Actions of agents that wait for the approval of the user, written by baukit-auth::pending_action';

CREATE UNIQUE INDEX IF NOT EXISTS pending_actions_question_idx
    ON pending_actions (credential_id, payload_hash) WHERE state = 'pending';

CREATE INDEX IF NOT EXISTS pending_actions_owner_idx
    ON pending_actions (owner_id, created_at DESC);

CREATE INDEX IF NOT EXISTS pending_actions_expiry_idx
    ON pending_actions (expires_at) WHERE state = 'pending';

CREATE INDEX IF NOT EXISTS pending_actions_decided_idx
    ON pending_actions (decided_at) WHERE decided_at IS NOT NULL;
