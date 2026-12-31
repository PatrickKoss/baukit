-- What the owner of the feed answered when an agent had to ask first, with the id of the action.
-- Copy this file after 0002_baukit_activity.sql.
--
-- A release that does not know the columns leaves both empty, which the check allows. It starts NOT
-- VALID and holds for every new row. 0004 validates it without blocking reads or writes.

SET lock_timeout = '5s';
SET statement_timeout = '1min';

ALTER TABLE baukit_activity_entries
    ADD COLUMN IF NOT EXISTS decision text NULL,
    ADD COLUMN IF NOT EXISTS pending_action_id uuid NULL;

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'baukit_activity_entries_decision_check'
          AND conrelid = 'baukit_activity_entries'::regclass
    ) THEN
        ALTER TABLE baukit_activity_entries
            ADD CONSTRAINT baukit_activity_entries_decision_check
            CHECK (
                (decision IS NULL OR decision IN ('approved', 'rejected'))
                AND (decision IS NULL) = (pending_action_id IS NULL)
            ) NOT VALID;
    END IF;
END
$$;
