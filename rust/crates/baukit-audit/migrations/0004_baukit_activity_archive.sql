-- The key of each activity feed and the place of its entries in the archive. Copy after
-- 0003_baukit_audit_archive.sql and after 0001_baukit_data_keys.sql of baukit-credential-vault, and
-- only when the product archives the activity feeds.
--
-- Both tables cascade from the feed, so an erasure also makes the archived entries unreadable.

SET lock_timeout = '5s';
SET statement_timeout = '1min';

CREATE TABLE IF NOT EXISTS baukit_activity_feed_keys (
    feed uuid PRIMARY KEY REFERENCES baukit_activity_feeds (feed) ON DELETE CASCADE,
    record_id uuid NOT NULL,
    ring text NOT NULL,
    -- The type of baukit_data_keys.version.
    -- squawk-ignore prefer-bigint-over-int
    key_version integer NOT NULL,
    nonce bytea NOT NULL,
    ciphertext bytea NOT NULL,
    CONSTRAINT baukit_activity_feed_keys_data_key FOREIGN KEY (ring, key_version)
        REFERENCES baukit_data_keys (ring, version) ON DELETE RESTRICT
);

CREATE INDEX IF NOT EXISTS baukit_activity_feed_keys_data_key_idx
    ON baukit_activity_feed_keys (ring, key_version, feed);

-- The bytes of one feed in the object of a segment.
CREATE TABLE IF NOT EXISTS baukit_activity_blocks (
    feed uuid NOT NULL REFERENCES baukit_activity_feeds (feed) ON DELETE CASCADE,
    segment uuid NOT NULL REFERENCES baukit_audit_archive_segments (id) ON DELETE CASCADE,
    first_byte bigint NOT NULL CHECK (first_byte >= 0),
    end_byte bigint NOT NULL,
    PRIMARY KEY (feed, segment),
    CHECK (end_byte > first_byte)
);

CREATE INDEX IF NOT EXISTS baukit_activity_blocks_segment ON baukit_activity_blocks (segment);
