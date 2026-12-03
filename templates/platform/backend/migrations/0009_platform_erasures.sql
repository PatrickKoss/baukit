{% if not context.auth_enabled %}-- Hub erasure requests this product applied: the fence that drops late entitlement
-- refreshes for an erased subject, and the outbox that reports completion to the hub.
CREATE TABLE platform_erasures (
    erasure_id uuid PRIMARY KEY,
    subject_digest bytea NOT NULL CHECK (octet_length(subject_digest) = 32),
    erased_at timestamptz NOT NULL DEFAULT now(),
    reported_at timestamptz
);

CREATE INDEX platform_erasures_subject_digest ON platform_erasures (subject_digest);
CREATE INDEX platform_erasures_unreported ON platform_erasures (erased_at) WHERE reported_at IS NULL;
{% endif -%}
