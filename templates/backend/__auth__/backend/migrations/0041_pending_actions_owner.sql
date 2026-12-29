-- The questions of agents end with the account they belong to.
SET lock_timeout = '5s';
SET statement_timeout = '1min';

ALTER TABLE pending_actions
    ADD CONSTRAINT pending_actions_owner_fk
    FOREIGN KEY (owner_id) REFERENCES user_identities (user_id) ON DELETE CASCADE NOT VALID;
ALTER TABLE pending_actions VALIDATE CONSTRAINT pending_actions_owner_fk;
