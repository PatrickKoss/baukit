-- Data keys of every ring, wrapped by the root key. See baukit-credential-vault/README.md.
--
-- Every table with a secret sealed by a ring references its key, so that a key in use cannot go away:
--   FOREIGN KEY (ring, key_version) REFERENCES baukit_data_keys (ring, version) ON DELETE RESTRICT

SET lock_timeout = '5s';
SET statement_timeout = '1min';

CREATE TABLE IF NOT EXISTS baukit_key_rings (
    ring text PRIMARY KEY CHECK (ring ~ '^[a-z][a-z0-9_]{0,47}$'),
    rotation_requested boolean NOT NULL DEFAULT false,
    root_key_since timestamptz NOT NULL
);

CREATE TABLE IF NOT EXISTS baukit_data_keys (
    ring text NOT NULL REFERENCES baukit_key_rings (ring),
    -- The associated data of every sealed field holds the version in four bytes.
    -- squawk-ignore prefer-bigint-over-int
    version integer NOT NULL CHECK (version >= 1),
    state text NOT NULL CHECK (state IN ('prepared', 'active', 'retiring')),
    wrapped_key bytea NOT NULL CHECK (octet_length(wrapped_key) = 60),
    state_changed_at timestamptz NOT NULL,
    PRIMARY KEY (ring, version)
);

CREATE UNIQUE INDEX IF NOT EXISTS baukit_data_keys_one_active ON baukit_data_keys (ring)
    WHERE state = 'active';
