-- The activity feed that a user may read. See baukit-audit/README.md for what goes into it.
--
-- The primary key of an entry starts with the feed, and its id is a UUIDv7 made from occurred_at,
-- so one index serves every page, every filter and the lookup of a repeated edit.

SET lock_timeout = '5s';
SET statement_timeout = '1min';

CREATE TABLE IF NOT EXISTS baukit_activity_feeds (
    feed uuid PRIMARY KEY,
    owner_kind text NOT NULL CHECK (owner_kind IN ('account', 'organization')),
    owner_id uuid NOT NULL,
    created_at timestamptz NOT NULL,
    UNIQUE (owner_kind, owner_id)
);

-- actor_feed has no foreign key: the entries of an organization outlive the feed of a member.
CREATE TABLE IF NOT EXISTS baukit_activity_entries (
    feed uuid NOT NULL REFERENCES baukit_activity_feeds (feed) ON DELETE CASCADE,
    id uuid NOT NULL,
    occurred_at timestamptz NOT NULL,
    action text NOT NULL CHECK (action ~ '^[a-z0-9._:-]{1,64}$'),
    outcome text NOT NULL CHECK (outcome IN ('succeeded', 'denied')),
    actor_kind text NOT NULL CHECK (actor_kind IN ('self', 'member', 'support', 'system')),
    actor_feed uuid NULL,
    via text NOT NULL CHECK (via IN ('session', 'api_token', 'oauth_client', 'system')),
    via_id uuid NULL,
    target_kind text NULL CHECK (target_kind ~ '^[a-z0-9._:-]{1,64}$'),
    target_id uuid NULL,
    item_count bigint NOT NULL CHECK (item_count > 0),
    PRIMARY KEY (feed, id),
    CHECK ((actor_kind = 'member') = (actor_feed IS NOT NULL)),
    CHECK ((via IN ('api_token', 'oauth_client')) = (via_id IS NOT NULL)),
    CHECK (target_id IS NULL OR target_kind IS NOT NULL)
);

-- The purge finds expired entries of every feed with it.
CREATE INDEX IF NOT EXISTS baukit_activity_entries_occurred_at
    ON baukit_activity_entries USING brin (occurred_at);

-- The merge of repeated edits raises item_count. Nothing else changes an entry.
REVOKE UPDATE ON baukit_activity_feeds, baukit_activity_entries FROM {{ context.app_crate }}_app;
GRANT UPDATE (item_count) ON baukit_activity_entries TO {{ context.app_crate }}_app;
