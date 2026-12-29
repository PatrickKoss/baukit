-- The requests of accounts for their archived activity, and the results. Copy after
-- 0005_baukit_activity_archive.sql.
--
-- Both tables cascade from the feed, so an erasure also deletes the requests and the results.

SET lock_timeout = '5s';
SET statement_timeout = '1min';

CREATE TABLE IF NOT EXISTS baukit_activity_requests (
    id uuid PRIMARY KEY,
    feed uuid NOT NULL REFERENCES baukit_activity_feeds (feed) ON DELETE CASCADE,
    period_start timestamptz NOT NULL,
    period_end timestamptz NOT NULL,
    state text NOT NULL CHECK (state IN ('queued', 'ready', 'failed')),
    created_at timestamptz NOT NULL,
    -- The parts that belong to the result. Those of an attempt that did not end have another one.
    result uuid NULL,
    expires_at timestamptz NULL,
    notified_at timestamptz NULL,
    CHECK (period_end > period_start),
    CHECK ((state = 'ready') = (result IS NOT NULL)),
    CHECK ((state = 'ready') = (expires_at IS NOT NULL)),
    CHECK (notified_at IS NULL OR state = 'ready')
);

CREATE UNIQUE INDEX IF NOT EXISTS baukit_activity_requests_one_open
    ON baukit_activity_requests (feed) WHERE state = 'queued';

CREATE INDEX IF NOT EXISTS baukit_activity_requests_feed
    ON baukit_activity_requests (feed, created_at);

CREATE INDEX IF NOT EXISTS baukit_activity_requests_created
    ON baukit_activity_requests (created_at);

-- One page of a result, sealed with the key of the feed.
CREATE TABLE IF NOT EXISTS baukit_activity_request_parts (
    request uuid NOT NULL REFERENCES baukit_activity_requests (id) ON DELETE CASCADE,
    result uuid NOT NULL,
    part bigint NOT NULL CHECK (part >= 0),
    sealed bytea NOT NULL,
    PRIMARY KEY (request, result, part)
);
