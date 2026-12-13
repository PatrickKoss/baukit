-- Copy after 0004_baukit_auth_browser_session_data_keys.sql.
--
-- Validates the constraints that 0004 added NOT VALID. It runs in its own transaction, so the
-- scan holds only a SHARE UPDATE EXCLUSIVE lock and writes continue.

SET lock_timeout = '5s';
SET statement_timeout = '15min';

ALTER TABLE baukit_auth_browser_sessions
    VALIDATE CONSTRAINT baukit_auth_browser_sessions_sealed_tokens;
ALTER TABLE baukit_auth_browser_sessions
    VALIDATE CONSTRAINT baukit_auth_browser_sessions_data_key;
