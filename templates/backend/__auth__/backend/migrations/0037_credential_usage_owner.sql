-- The daily counts of writes and spending, and the spend holds, end with the account they belong to.
SET lock_timeout = '5s';
SET statement_timeout = '1min';

ALTER TABLE credential_usage
    ADD CONSTRAINT credential_usage_owner_fk
    FOREIGN KEY (owner_id) REFERENCES user_identities (user_id) ON DELETE CASCADE NOT VALID;
ALTER TABLE credential_usage VALIDATE CONSTRAINT credential_usage_owner_fk;

ALTER TABLE spend_holds
    ADD CONSTRAINT spend_holds_owner_fk
    FOREIGN KEY (owner_id) REFERENCES user_identities (user_id) ON DELETE CASCADE NOT VALID;
ALTER TABLE spend_holds VALIDATE CONSTRAINT spend_holds_owner_fk;
