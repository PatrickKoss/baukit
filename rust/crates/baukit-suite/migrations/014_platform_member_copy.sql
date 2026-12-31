-- Independent of the other suite tables. Copy into the product's forward migrations when it uses
-- platform::member_copy, after the baukit-jobs and baukit-erasure migrations.
--
-- platform_member_reads numbers the reads of the hub and the writes of their answers. An answer is
-- stored for a person only when its read started after the newest write about that person. The
-- numbers are compared across transactions, so the sequence must keep CACHE 1.

SET lock_timeout = '5s';
SET statement_timeout = '1min';

CREATE SEQUENCE IF NOT EXISTS platform_member_reads CACHE 1;

-- listed_at is 0 until the first complete listing. too_large_time is the last listing that found more
-- members than the product lists, and null once a listing succeeds.
CREATE TABLE IF NOT EXISTS platform_member_organizations (
    organization_id uuid PRIMARY KEY,
    listed_at bigint NOT NULL DEFAULT 0 CHECK (listed_at >= 0),
    listed_time timestamptz,
    too_large_time timestamptz
);

CREATE INDEX IF NOT EXISTS platform_member_organizations_listed_time_idx
    ON platform_member_organizations (listed_time NULLS FIRST, organization_id);

CREATE TABLE IF NOT EXISTS platform_members (
    organization_id uuid NOT NULL REFERENCES platform_member_organizations ON DELETE CASCADE,
    suite_subject text NOT NULL CHECK (suite_subject <> ''),
    account_role text NOT NULL CHECK (account_role IN ('owner', 'admin', 'billing', 'member')),
    PRIMARY KEY (organization_id, suite_subject)
);

CREATE INDEX IF NOT EXISTS platform_members_suite_subject_idx ON platform_members (suite_subject);

-- The number of the last write about a person. The sweep deletes it after a day, because no read
-- lives that long.
CREATE TABLE IF NOT EXISTS platform_member_people (
    suite_subject text PRIMARY KEY CHECK (suite_subject <> ''),
    read_at bigint NOT NULL CHECK (read_at > 0),
    read_time timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS platform_member_people_read_time_idx ON platform_member_people (read_time);

-- What the product still has to ask the hub. An empty suite_subject asks for everybody.
CREATE TABLE IF NOT EXISTS platform_member_requests (
    organization_id uuid NOT NULL REFERENCES platform_member_organizations ON DELETE CASCADE,
    suite_subject text NOT NULL,
    asked_at bigint NOT NULL CHECK (asked_at > 0),
    asked_time timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (organization_id, suite_subject)
);

CREATE INDEX IF NOT EXISTS platform_member_requests_suite_subject_idx ON platform_member_requests (suite_subject);
CREATE INDEX IF NOT EXISTS platform_member_requests_asked_time_idx ON platform_member_requests (asked_time);
