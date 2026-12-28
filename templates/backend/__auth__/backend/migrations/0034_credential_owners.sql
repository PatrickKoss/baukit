-- API tokens and grants of connected OAuth clients end with the account they belong to.
SET lock_timeout = '5s';
SET statement_timeout = '1min';

ALTER TABLE api_tokens
    ADD CONSTRAINT api_tokens_owner_fk
    FOREIGN KEY (owner_id) REFERENCES user_identities (user_id) ON DELETE CASCADE NOT VALID;
ALTER TABLE api_tokens VALIDATE CONSTRAINT api_tokens_owner_fk;

ALTER TABLE api_tokens
    ADD CONSTRAINT api_tokens_expires_at_set CHECK (expires_at IS NOT NULL) NOT VALID;
ALTER TABLE api_tokens VALIDATE CONSTRAINT api_tokens_expires_at_set;

ALTER TABLE client_grants
    ADD CONSTRAINT client_grants_owner_fk
    FOREIGN KEY (owner_id) REFERENCES user_identities (user_id) ON DELETE CASCADE NOT VALID;
ALTER TABLE client_grants VALIDATE CONSTRAINT client_grants_owner_fk;
