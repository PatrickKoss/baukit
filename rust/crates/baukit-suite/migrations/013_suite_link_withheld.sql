-- Copy after 012_suite_request_secret_data_key_index.sql, before the store code that writes it.
--
-- last_withheld_at is the time of the newest event the product held back from the link. The
-- cleanup keeps a link that never delivered or received anything while replay can still send that
-- event. The new column does not rewrite the table.
--
-- The update covers the events that 0.46 withheld. Their outbox rows live for 30 days.

SET lock_timeout = '5s';
SET statement_timeout = '1min';

ALTER TABLE suite_links ADD COLUMN IF NOT EXISTS last_withheld_at timestamptz;

UPDATE suite_links l SET last_withheld_at = withheld.newest
FROM (
    SELECT payload->>'link_id' AS link_id, max(updated_at) AS newest
    FROM job_outbox
    WHERE job_type = 'suite.events.deliver' AND last_error = 'suite_delivery_withheld'
    GROUP BY payload->>'link_id'
) withheld
WHERE l.id::text = withheld.link_id AND l.last_withheld_at IS NULL;
