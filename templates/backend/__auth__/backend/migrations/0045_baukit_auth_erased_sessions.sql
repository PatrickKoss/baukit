-- Reference schema for the browser sessions that ended because their profile was erased, which
-- baukit-auth's browser session backend reads. Copy it after 0002_baukit_auth_browser_sessions.sql.
--
-- erase_profile_browser_sessions keeps a row for each cookie that a browser may still send, so that
-- its next refresh answers profile_erased. A row holds two random ids and SHA-256 of the random
-- cookie secret, and names neither a subject nor a profile. expires_at is the earlier
-- one of the idle end and the absolute end of the session. The purge deletes the row after that.

SET lock_timeout = '5s';
SET statement_timeout = '1min';

CREATE TABLE IF NOT EXISTS baukit_auth_erased_sessions (
    id UUID PRIMARY KEY,
    family_id UUID NOT NULL,
    secret_hash BYTEA NOT NULL CHECK (octet_length(secret_hash) = 32),
    expires_at TIMESTAMPTZ NOT NULL
);

COMMENT ON TABLE baukit_auth_erased_sessions IS
    'Cookies of browser sessions that a profile erasure ended; secret_hash is SHA-256 of the cookie secret';

CREATE INDEX IF NOT EXISTS baukit_auth_erased_sessions_family_idx
    ON baukit_auth_erased_sessions (family_id);
CREATE INDEX IF NOT EXISTS baukit_auth_erased_sessions_expires_at_idx
    ON baukit_auth_erased_sessions (expires_at);
