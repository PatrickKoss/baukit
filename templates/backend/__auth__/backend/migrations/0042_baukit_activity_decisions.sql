-- What the owner of the feed answered when an agent had to ask first, with the id of the action.
-- Copy this file after 0002_baukit_activity.sql.
--
-- A release that does not know the columns leaves both empty, which the check allows.

SET lock_timeout = '5s';
SET statement_timeout = '1min';

ALTER TABLE baukit_activity_entries
    ADD COLUMN IF NOT EXISTS decision text NULL,
    ADD COLUMN IF NOT EXISTS pending_action_id uuid NULL;

ALTER TABLE baukit_activity_entries
    DROP CONSTRAINT IF EXISTS baukit_activity_entries_decision_check;
ALTER TABLE baukit_activity_entries
    ADD CONSTRAINT baukit_activity_entries_decision_check
    CHECK (
        (decision IS NULL OR decision IN ('approved', 'rejected'))
        AND (decision IS NULL) = (pending_action_id IS NULL)
    ) NOT VALID;
ALTER TABLE baukit_activity_entries
    VALIDATE CONSTRAINT baukit_activity_entries_decision_check;
