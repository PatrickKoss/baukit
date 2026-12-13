-- Copy after 0003_baukit_auth_browser_session_record_ids.sql and after
-- 0001_baukit_data_keys.sql of baukit-credential-vault.
--
-- Each row names the managed data key that sealed its tokens. A rotated or revoked row drops its
-- tokens and its key, so that it keeps no old key alive. The migration deletes the rows that the
-- configured key ring sealed, because no managed key opens them. Their users sign in again.
--
-- The constraints start NOT VALID. 0005 validates them without blocking writes, and 0006 creates
-- the index.

SET lock_timeout = '5s';
SET statement_timeout = '1min';

ALTER TABLE baukit_auth_browser_sessions ADD COLUMN IF NOT EXISTS ring text;
-- A rotated or revoked row has no tokens and no key.
-- squawk-ignore ban-drop-not-null
ALTER TABLE baukit_auth_browser_sessions ALTER COLUMN key_version DROP NOT NULL;
-- squawk-ignore ban-drop-not-null
ALTER TABLE baukit_auth_browser_sessions ALTER COLUMN refresh_token DROP NOT NULL;

DELETE FROM baukit_auth_browser_sessions WHERE ring IS NULL AND refresh_token IS NOT NULL;

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'baukit_auth_browser_sessions_sealed_tokens'
          AND conrelid = 'baukit_auth_browser_sessions'::regclass
    ) THEN
        ALTER TABLE baukit_auth_browser_sessions
            ADD CONSTRAINT baukit_auth_browser_sessions_sealed_tokens CHECK (
                (num_nulls(ring, key_version, record_id, refresh_token) = 0)
                OR (
                    num_nonnulls(
                        ring, key_version, record_id, refresh_token, id_token, grace_access_token
                    ) = 0
                    AND (rotated_to IS NOT NULL OR revoked_at IS NOT NULL)
                )
            ) NOT VALID;
    END IF;
END
$$;

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'baukit_auth_browser_sessions_data_key'
          AND conrelid = 'baukit_auth_browser_sessions'::regclass
    ) THEN
        ALTER TABLE baukit_auth_browser_sessions
            ADD CONSTRAINT baukit_auth_browser_sessions_data_key FOREIGN KEY (ring, key_version)
            REFERENCES baukit_data_keys (ring, version) ON DELETE RESTRICT NOT VALID;
    END IF;
END
$$;
