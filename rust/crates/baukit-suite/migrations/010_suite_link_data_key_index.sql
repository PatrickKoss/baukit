-- no-transaction
--
-- Copy after 009_suite_data_keys_validate.sql.
--
-- The rotation counts the rows of each data key and walks the rows of older keys in id order.

-- sqlx sends the file as one query, and PostgreSQL runs a query with several
-- statements as one transaction block, where CONCURRENTLY fails. A SET in this
-- file would break it, so the file holds only the index. Its SHARE UPDATE
-- EXCLUSIVE lock does not queue reads or writes behind it.
-- squawk-ignore require-lock-timeout, require-statement-timeout
CREATE INDEX CONCURRENTLY IF NOT EXISTS suite_links_data_key_idx
    ON suite_links (secret_ring, secret_key_version, id);
