-- Copy after 008_suite_data_keys.sql.
--
-- Validates the constraints that 008 added NOT VALID. It runs in its own transaction, so the
-- scans hold only SHARE UPDATE EXCLUSIVE locks and writes continue.

SET lock_timeout = '5s';
SET statement_timeout = '15min';

ALTER TABLE suite_links VALIDATE CONSTRAINT suite_links_sealed_secret;
ALTER TABLE suite_links VALIDATE CONSTRAINT suite_links_secret_data_key;
ALTER TABLE suite_link_requests VALIDATE CONSTRAINT suite_link_requests_sealed_secrets;
ALTER TABLE suite_link_requests VALIDATE CONSTRAINT suite_link_requests_verifier_data_key;
ALTER TABLE suite_link_requests VALIDATE CONSTRAINT suite_link_requests_secret_data_key;
