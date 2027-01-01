-- What the archive of the audit chains holds. Copy after 0003_baukit_activity_decisions.sql. See the
-- section on the archive in baukit-audit/README.md.
--
-- Without a configured archive the tables only say how old each chain is.

SET lock_timeout = '5s';
SET statement_timeout = '15min';

-- A product without an activity feed has no such table.
DO $$
BEGIN
    IF to_regclass('baukit_activity_entries') IS NOT NULL THEN
        ALTER TABLE baukit_activity_entries
            VALIDATE CONSTRAINT baukit_activity_entries_decision_check;
    END IF;
END
$$;

SET statement_timeout = '1min';

-- One row for each head. oldest_at is the time of the entry at the anchor, NULL in an empty chain.
-- first_seq is the first entry the archive still holds, NULL until the chain has a segment.
-- checked_at and check_result belong to the last finished verification of the archive. checked_to is the
-- last entry that an unfinished one has read. read_failed_at is the last time that a store or the database
-- failed during a check, NULL after a check that read everything.
CREATE TABLE IF NOT EXISTS baukit_audit_archive_chains (
    tenant_id text PRIMARY KEY REFERENCES baukit_audit_heads (tenant_id),
    kind text NOT NULL CHECK (kind IN ('main', 'consent', 'billing')),
    oldest_at timestamptz NULL,
    first_seq bigint NULL CHECK (first_seq >= 1),
    first_prev_hash bytea NULL CHECK (length(first_prev_hash) = 32),
    not_before timestamptz NOT NULL DEFAULT '-infinity',
    checked_at timestamptz NULL,
    checked_to bigint NULL,
    check_result text NULL CHECK (check_result IN ('intact', 'broken', 'out_of_reach')),
    read_failed_at timestamptz NULL,
    CHECK ((checked_at IS NULL) = (check_result IS NULL)),
    CHECK ((first_seq IS NULL) = (first_prev_hash IS NULL))
);

CREATE INDEX IF NOT EXISTS baukit_audit_archive_chains_oldest
    ON baukit_audit_archive_chains (kind, oldest_at);

-- A run writes its row before its first object. Until the deadline it may still send objects. The
-- columns after the deadline are NULL until the row is stored, and in a segment of the activity log.
-- stores holds the ids of the stores with its copies. ended_at is the time at which a stored segment expired.
CREATE TABLE IF NOT EXISTS baukit_audit_archive_segments (
    id uuid PRIMARY KEY,
    kind text NOT NULL CHECK (kind IN ('main', 'consent', 'billing', 'activity')),
    tenant_id text NULL REFERENCES baukit_audit_archive_chains (tenant_id),
    status text NOT NULL CHECK (status IN ('writing', 'stored', 'abandoned', 'expiring', 'emptied')),
    stores text[] NOT NULL CHECK (
        cardinality(stores) BETWEEN 1 AND 2 AND array_position(stores, NULL) IS NULL
        AND stores[1] IS DISTINCT FROM stores[2]
    ),
    deadline timestamptz NOT NULL,
    first_seq bigint NULL,
    last_seq bigint NULL,
    first_prev_hash bytea NULL CHECK (length(first_prev_hash) = 32),
    last_hash bytea NULL CHECK (length(last_hash) = 32),
    first_at timestamptz NULL,
    last_at timestamptz NULL,
    ended_at timestamptz NULL,
    CHECK ((kind = 'activity') = (tenant_id IS NULL)),
    CHECK (last_seq >= first_seq),
    CHECK (status IN ('writing', 'abandoned', 'emptied') OR kind = 'activity' OR (
        first_seq IS NOT NULL AND last_seq IS NOT NULL AND first_prev_hash IS NOT NULL
        AND last_hash IS NOT NULL AND first_at IS NOT NULL AND last_at IS NOT NULL))
);

-- At most one run works on a chain.
CREATE UNIQUE INDEX IF NOT EXISTS baukit_audit_archive_segments_one_writer
    ON baukit_audit_archive_segments (tenant_id) WHERE status = 'writing' AND tenant_id IS NOT NULL;

-- At most one run works on the activity log.
CREATE UNIQUE INDEX IF NOT EXISTS baukit_audit_archive_segments_one_activity_writer
    ON baukit_audit_archive_segments (kind) WHERE status = 'writing' AND kind = 'activity';

CREATE INDEX IF NOT EXISTS baukit_audit_archive_segments_chain
    ON baukit_audit_archive_segments (tenant_id, first_seq);

CREATE INDEX IF NOT EXISTS baukit_audit_archive_segments_status
    ON baukit_audit_archive_segments (status, deadline);

-- The digest that every copy of an object was read back with. The row of a payload object goes when
-- the object is deleted, and removing is true from before the first of its copies is. last_at is the time
-- of its last entry, NULL for headers, blocks and consents. consents is the number of consents in it. Each
-- has a row in baukit_audit_archived_consents, so a lost row is not taken for the end of a consent. The last
-- three columns belong to the checks of blocks. The ones of a chain are in its row.
CREATE TABLE IF NOT EXISTS baukit_audit_archive_objects (
    segment uuid NOT NULL REFERENCES baukit_audit_archive_segments (id) ON DELETE CASCADE,
    part text NOT NULL,
    length bigint NOT NULL CHECK (length > 0),
    sha256 bytea NOT NULL CHECK (length(sha256) = 32),
    last_at timestamptz NULL,
    removing boolean NOT NULL DEFAULT false,
    consents bigint NULL CHECK (consents >= 0),
    checked_at timestamptz NULL,
    check_result text NULL CHECK (check_result IN ('intact', 'broken')),
    read_failed_at timestamptz NULL,
    PRIMARY KEY (segment, part),
    CHECK (last_at IS NOT NULL OR part IN ('headers', 'blocks', 'consent'))
);

CREATE INDEX IF NOT EXISTS baukit_audit_archive_objects_part
    ON baukit_audit_archive_objects (part, last_at);

-- The archived consents and the archived erasures, which end consents. ended_at is the end of a
-- consent. An ending can outlive its segment, because a consent it ends may still be an entry row.
CREATE TABLE IF NOT EXISTS baukit_audit_archived_consents (
    tenant_id text NOT NULL REFERENCES baukit_audit_archive_chains (tenant_id),
    seq bigint NOT NULL,
    subject uuid NOT NULL,
    event_type text NOT NULL CHECK (event_type IN ('consent_changed', 'subject_erased')),
    data_class text NOT NULL,
    purpose text NULL,
    change text NULL,
    occurred_at timestamptz NOT NULL,
    ended_at timestamptz NULL,
    PRIMARY KEY (tenant_id, seq),
    CHECK ((event_type = 'consent_changed') = (purpose IS NOT NULL AND change IS NOT NULL))
);

CREATE INDEX IF NOT EXISTS baukit_audit_archived_consents_subject
    ON baukit_audit_archived_consents (tenant_id, subject);

-- The claims of this database on each archive store, so a copy of the database deletes nothing there. owner
-- is in the object owner/database of the store, and value in the object owner/run-<number>. next_value is the
-- value of a claim that has begun. The claims up to forgotten_to are deleted. origin names the cluster, its
-- timeline and the database. When it changes, the claims wait until waits_until.
CREATE TABLE IF NOT EXISTS baukit_audit_archive_owners (
    store text PRIMARY KEY,
    owner uuid NOT NULL,
    bound boolean NOT NULL DEFAULT false,
    number bigint NOT NULL DEFAULT 0 CHECK (number >= 0),
    value uuid NULL,
    next_value uuid NULL,
    forgotten_to bigint NOT NULL DEFAULT 0 CHECK (forgotten_to <= number),
    origin text NOT NULL,
    waits_until timestamptz NULL,
    CHECK ((number = 0) = (value IS NULL))
);

-- Keeps the row of a chain in step with its head. An append writes its entry before the head, and
-- retention moves the anchor before it deletes, so the entry at the anchor is there. It runs with the
-- rights of its owner, so a login that appends or purges needs none on the tables of the archive.
CREATE OR REPLACE FUNCTION baukit_audit_archive_follow_head() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER AS $$
BEGIN
    IF TG_OP = 'INSERT' THEN
        INSERT INTO baukit_audit_archive_chains (tenant_id, kind) VALUES (
            NEW.tenant_id,
            CASE right(NEW.tenant_id, 8)
                WHEN '#consent' THEN 'consent' WHEN '#billing' THEN 'billing' ELSE 'main'
            END
        ) ON CONFLICT (tenant_id) DO NOTHING;
    ELSIF NEW.anchor_seq <> OLD.anchor_seq OR OLD.seq < OLD.anchor_seq THEN
        UPDATE baukit_audit_archive_chains SET oldest_at = (
            SELECT occurred_at FROM baukit_audit_entries
            WHERE tenant_id = NEW.tenant_id AND seq = NEW.anchor_seq
        ) WHERE tenant_id = NEW.tenant_id;
    END IF;
    RETURN NULL;
END;
$$;

CREATE OR REPLACE TRIGGER baukit_audit_archive_follow_head
    AFTER INSERT OR UPDATE ON baukit_audit_heads
    FOR EACH ROW EXECUTE FUNCTION baukit_audit_archive_follow_head();

-- The anchor of an archived chain moves only over entries that one stored segment holds. It runs with the
-- rights of its owner too.
CREATE OR REPLACE FUNCTION baukit_audit_archive_anchor_guard() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER AS $$
BEGIN
    IF EXISTS (
        SELECT FROM baukit_audit_archive_chains
        WHERE tenant_id = OLD.tenant_id AND first_seq IS NOT NULL
    ) AND NOT EXISTS (
        SELECT FROM baukit_audit_archive_segments
        WHERE tenant_id = OLD.tenant_id AND status = 'stored'
            AND first_seq = OLD.anchor_seq AND first_prev_hash = OLD.anchor_prev_hash
            AND last_seq = NEW.anchor_seq - 1 AND last_hash = NEW.anchor_prev_hash
    ) THEN
        RAISE EXCEPTION 'no stored segment holds the entries before the new anchor'
            USING ERRCODE = 'insufficient_privilege';
    END IF;
    RETURN NEW;
END;
$$;

CREATE OR REPLACE TRIGGER baukit_audit_archive_anchor_guard
    BEFORE UPDATE ON baukit_audit_heads
    FOR EACH ROW WHEN (NEW.anchor_seq <> OLD.anchor_seq)
    EXECUTE FUNCTION baukit_audit_archive_anchor_guard();

-- Ends archived consents in the transaction that writes the ending, whichever version of the application
-- writes it, so the end is known before retention empties the payload that names the purpose. An erasure in
-- the main chain ends the consents given up to its time too, because an older version writes none to the
-- consent chain once the consents are archived. The rule is the one of consent_end in baukit-audit.
CREATE OR REPLACE FUNCTION baukit_audit_archive_end_consents() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER AS $$
BEGIN
    UPDATE baukit_audit_archived_consents AS consent SET ended_at = NEW.occurred_at
    WHERE consent.tenant_id IN (NEW.tenant_id, left(NEW.tenant_id, -8), NEW.tenant_id || '#consent')
        AND consent.subject = NEW.subject
        AND consent.event_type = 'consent_changed' AND consent.change <> 'withdrawn'
        AND (consent.ended_at IS NULL OR consent.ended_at > NEW.occurred_at)
        AND (NEW.event_type = 'subject_erased' OR consent.purpose = NEW.payload->>'purpose')
        AND (consent.tenant_id = NEW.tenant_id
            OR (consent.data_class = 'privacy' AND right(NEW.tenant_id, 8) = '#consent'
                AND consent.tenant_id = left(NEW.tenant_id, -8))
            OR (NEW.event_type = 'subject_erased' AND consent.tenant_id = NEW.tenant_id || '#consent'
                AND consent.occurred_at <= NEW.occurred_at));
    RETURN NULL;
END;
$$;

CREATE OR REPLACE TRIGGER baukit_audit_archive_end_consents
    AFTER INSERT ON baukit_audit_entries
    FOR EACH ROW WHEN (NEW.event_type IN ('consent_changed', 'subject_erased'))
    EXECUTE FUNCTION baukit_audit_archive_end_consents();

-- The archive of a chain begins with its first segment and then only loses segments at the front.
CREATE OR REPLACE FUNCTION baukit_audit_archive_chains_guard() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'UPDATE' AND NEW.tenant_id = OLD.tenant_id AND NEW.kind = OLD.kind
        AND ((NEW.first_seq, NEW.first_prev_hash) IS NOT DISTINCT FROM (OLD.first_seq, OLD.first_prev_hash)
            OR EXISTS (
                SELECT FROM baukit_audit_archive_segments
                WHERE tenant_id = OLD.tenant_id AND status = 'stored' AND (
                    (OLD.first_seq IS NULL AND first_seq = NEW.first_seq
                        AND first_prev_hash = NEW.first_prev_hash)
                    OR (first_seq = OLD.first_seq AND last_seq = NEW.first_seq - 1
                        AND last_hash = NEW.first_prev_hash))))
    THEN
        RETURN NEW;
    END IF;
    RAISE EXCEPTION 'the archive of a chain only loses its first segment'
        USING ERRCODE = 'insufficient_privilege';
END;
$$;

CREATE OR REPLACE TRIGGER baukit_audit_archive_chains_guard
    BEFORE UPDATE OR DELETE ON baukit_audit_archive_chains
    FOR EACH ROW EXECUTE FUNCTION baukit_audit_archive_chains_guard();

CREATE OR REPLACE TRIGGER baukit_audit_archive_chains_no_truncate
    BEFORE TRUNCATE ON baukit_audit_archive_chains
    FOR EACH STATEMENT EXECUTE FUNCTION baukit_audit_archive_chains_guard();

-- A segment goes from writing to stored or abandoned. A stored one of a chain expires after the
-- archive of the chain begins behind it. The row goes last, after its objects.
CREATE OR REPLACE FUNCTION baukit_audit_archive_segments_guard() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'INSERT' AND NEW.status = 'writing' THEN
        RETURN NEW;
    END IF;
    IF TG_OP = 'DELETE' AND OLD.status = 'emptied' THEN
        RETURN OLD;
    END IF;
    IF TG_OP = 'UPDATE' AND (NEW.id, NEW.kind, NEW.tenant_id, NEW.stores, NEW.deadline)
            IS NOT DISTINCT FROM (OLD.id, OLD.kind, OLD.tenant_id, OLD.stores, OLD.deadline) THEN
        IF OLD.status = 'writing' AND NEW.status IN ('stored', 'abandoned') THEN
            RETURN NEW;
        END IF;
        IF (NEW.first_seq, NEW.last_seq, NEW.first_prev_hash, NEW.last_hash, NEW.first_at, NEW.last_at)
                IS NOT DISTINCT FROM
                (OLD.first_seq, OLD.last_seq, OLD.first_prev_hash, OLD.last_hash, OLD.first_at, OLD.last_at)
            AND ((OLD.status IN ('abandoned', 'expiring') AND NEW.status = 'emptied')
                OR (OLD.status = 'stored' AND NEW.status = 'expiring' AND (
                    OLD.kind = 'activity' OR EXISTS (
                        SELECT FROM baukit_audit_archive_chains
                        WHERE tenant_id = OLD.tenant_id AND first_seq > OLD.last_seq))))
        THEN
            RETURN NEW;
        END IF;
    END IF;
    RAISE EXCEPTION 'a segment of the archive cannot change like this'
        USING ERRCODE = 'insufficient_privilege';
END;
$$;

CREATE OR REPLACE TRIGGER baukit_audit_archive_segments_guard
    BEFORE INSERT OR UPDATE OR DELETE ON baukit_audit_archive_segments
    FOR EACH ROW EXECUTE FUNCTION baukit_audit_archive_segments_guard();

CREATE OR REPLACE TRIGGER baukit_audit_archive_segments_no_truncate
    BEFORE TRUNCATE ON baukit_audit_archive_segments
    FOR EACH STATEMENT EXECUTE FUNCTION baukit_audit_archive_segments_guard();

-- Whether a chain has an archive. Every login may ask, so one that appends or purges needs rights on the
-- tables of the archive only after the first segment of a chain is stored.
CREATE OR REPLACE FUNCTION baukit_audit_archive_started(chain text) RETURNS boolean
LANGUAGE sql STABLE SECURITY DEFINER AS $$
    SELECT EXISTS (
        SELECT FROM baukit_audit_archive_chains WHERE tenant_id = chain AND first_seq IS NOT NULL
    )
$$;

-- Without a fixed search path a temporary table of the session could stand in for a table of the archive.
DO $$
DECLARE
    tables text := (
        SELECT namespace.nspname FROM pg_catalog.pg_class AS class
        JOIN pg_catalog.pg_namespace AS namespace ON namespace.oid = class.relnamespace
        WHERE class.oid = 'baukit_audit_archive_chains'::regclass
    );
    guard text;
BEGIN
    FOREACH guard IN ARRAY ARRAY[
        'baukit_audit_archive_follow_head', 'baukit_audit_archive_anchor_guard',
        'baukit_audit_archive_end_consents', 'baukit_audit_archive_chains_guard',
        'baukit_audit_archive_segments_guard'
    ] LOOP
        EXECUTE format(
            'ALTER FUNCTION %I.%I() SET search_path = pg_catalog, %I, pg_temp', tables, guard, tables
        );
        EXECUTE format('REVOKE ALL ON FUNCTION %I.%I() FROM PUBLIC', tables, guard);
    END LOOP;
    EXECUTE format(
        'ALTER FUNCTION %I.baukit_audit_archive_started(text) SET search_path = pg_catalog, %I, pg_temp',
        tables, tables
    );
END;
$$;

INSERT INTO baukit_audit_archive_chains (tenant_id, kind, oldest_at)
SELECT head.tenant_id,
    CASE right(head.tenant_id, 8)
        WHEN '#consent' THEN 'consent' WHEN '#billing' THEN 'billing' ELSE 'main'
    END,
    entry.occurred_at
FROM baukit_audit_heads AS head
LEFT JOIN baukit_audit_entries AS entry
    ON entry.tenant_id = head.tenant_id AND entry.seq = head.anchor_seq
ON CONFLICT (tenant_id) DO NOTHING;

-- Only a login of the archive job writes these tables.
REVOKE INSERT, UPDATE, DELETE ON baukit_audit_archive_chains, baukit_audit_archive_segments,
    baukit_audit_archive_objects, baukit_audit_archived_consents,
    baukit_audit_archive_owners FROM {{ context.app_crate }}_app;
