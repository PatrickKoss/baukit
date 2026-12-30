-- Gives the account that signs in what no route can create: connected clients and the questions they
-- asked. Half of the clients are expired, because only an ended one can be reconnected. The API tokens
-- stay below the limit of an account, so POST /api-tokens can still add some.
-- The account gets its id from the first request, hence the trigger. The owner of an item is the UUIDv5
-- of the subject in the OWNER_NAMESPACE of the backend's postgres crate.
CREATE EXTENSION "uuid-ossp";

CREATE FUNCTION seed_account() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    item_owner uuid := uuid_generate_v5('6a3f2c1e-8d4b-4f7a-9e05-b1c2d3e4f5a6', NEW.subject);
BEGIN
    INSERT INTO api_tokens (
        id, owner_id, name, token_hash, token_prefix, grants, created_at, expires_at
    )
    SELECT gen_random_uuid(), NEW.user_id, 'Token ' || number,
        sha256(convert_to('token ' || number || NEW.user_id, 'UTF8')), 'seeded',
        ARRAY['items:read'], now(), now() + interval '30 days'
    FROM generate_series(1, 5) AS number;

    WITH clients AS (
        INSERT INTO client_grants (
            id, owner_id, issuer, client_id, permissions, ask_first, created_at, expires_at
        )
        SELECT gen_random_uuid(), NEW.user_id, 'http://localhost:8081/realms/platform-fixture',
            'client-' || number, ARRAY['items:read', 'items:delete'], ARRAY['items:delete'],
            now() - interval '60 days',
            now() + CASE WHEN number > 20 THEN interval '-30 days' ELSE interval '30 days' END
        FROM generate_series(1, 40) AS number
        RETURNING id, expires_at
    ), owners AS (
        INSERT INTO sync_revisions (owner_id, last_revision) VALUES (item_owner, 1)
        RETURNING owner_id
    ), asked AS (
        INSERT INTO items (owner_id, id, name, revision)
        SELECT owners.owner_id, clients.id, 'Seeded item', 1
        FROM owners CROSS JOIN clients
        WHERE clients.expires_at > now()
        RETURNING id
    )
    INSERT INTO pending_actions (
        id, owner_id, via_kind, credential_id, kind, permissions, payload, payload_hash,
        created_at, expires_at, state
    )
    SELECT gen_random_uuid(), NEW.user_id, 'oauth_client', asked.id, 'item.delete',
        ARRAY['items:delete'], jsonb_build_object('itemId', asked.id, 'revision', 1),
        sha256(convert_to(asked.id::text, 'UTF8')), now(), now() + interval '1 day', 'pending'
    FROM asked;
    RETURN NULL;
END
$$;

CREATE TRIGGER seed_account AFTER INSERT ON user_identities
    FOR EACH ROW EXECUTE FUNCTION seed_account();
