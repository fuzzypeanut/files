-- The empty scope is reserved for the installation. An organization always
-- comes from a verified, nonempty delegation. No limits on upgrade.
CREATE TABLE retention_policy (
    scope text PRIMARY KEY,
    revision bigint NOT NULL DEFAULT 0 CHECK (revision BETWEEN 0 AND 9007199254740991),
    limits jsonb NOT NULL DEFAULT '{}' CHECK (jsonb_typeof(limits) = 'object')
);
INSERT INTO retention_policy (scope) VALUES ('');

-- Retain the old rules during the grace period. A second, shorter limit
-- cannot cancel the protection from an earlier change.
CREATE TABLE retention_protection (
    scope text NOT NULL REFERENCES retention_policy,
    revision bigint NOT NULL,
    prior_limits jsonb NOT NULL,
    until_at timestamptz NOT NULL,
    PRIMARY KEY (scope, revision)
);
CREATE INDEX retention_protection_expiry ON retention_protection (until_at);

-- Deliberately contains neither paths nor file identifiers. The notice is
-- visible even to a member who next signs in after the grace period.
CREATE TABLE retention_notice (
    organization text NOT NULL,
    actor uuid NOT NULL,
    until_at timestamptz NOT NULL,
    PRIMARY KEY (organization, actor, until_at)
);

-- Actor and route are part of the key. A confirmation stores an opaque
-- fingerprint of the impact, never a list of affected files or members.
CREATE TABLE retention_policy_request (
    scope text NOT NULL REFERENCES retention_policy,
    actor uuid NOT NULL,
    request_id uuid NOT NULL,
    request jsonb NOT NULL,
    response jsonb NOT NULL,
    confirmation uuid UNIQUE,
    impact text CHECK (impact ~ '^[0-9a-f]{64}$'),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (scope, actor, request_id),
    CHECK ((confirmation IS NULL) = (impact IS NULL))
);
CREATE INDEX retention_policy_request_expiry ON retention_policy_request (created_at);

-- A dev.10 worker can still be connected during an expand migration or
-- rollback. It uses only the member's saved deadlines. Reject its entire
-- transaction, including queued object removals, if a later minimum or
-- a still-protected prior minimum covers the row. New connections identify
-- the policy-aware implementation. This is version compatibility, not an
-- authorization mechanism.
CREATE FUNCTION guard_legacy_retention() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    tenant text;
    setting text;
    since timestamptz;
    minimum_days integer;
BEGIN
    IF TG_TABLE_NAME = 'node' THEN
        tenant := OLD.organization;
        since := OLD.trashed_at;
        setting := 'org.fuzzypeanut.files.trash-days';
    ELSE
        SELECT organization INTO tenant FROM node WHERE id=OLD.node;
        -- A parent deletion has already checked the trash root.
        IF NOT FOUND THEN RETURN OLD; END IF;
        since := OLD.created_at;
        setting := 'org.fuzzypeanut.files.revision-days';
    END IF;

    -- Wait for any policy writer, then inspect both levels before deleting.
    PERFORM 1 FROM retention_policy WHERE scope='' FOR SHARE;
    SELECT max((rules->setting->>'min')::integer) INTO minimum_days
    FROM (
        SELECT limits AS rules FROM retention_policy WHERE scope IN ('',tenant)
        UNION ALL
        SELECT prior_limits FROM retention_protection
        WHERE scope IN ('',tenant) AND until_at>clock_timestamp()
    ) policies;
    IF minimum_days IS NOT NULL AND since >= clock_timestamp()-make_interval(days => minimum_days) THEN
        RAISE EXCEPTION 'retention minimum requires a policy-aware Files worker' USING ERRCODE = '55000';
    END IF;
    RETURN OLD;
END
$$;

CREATE TRIGGER protect_legacy_trash BEFORE DELETE ON node
    FOR EACH ROW WHEN (OLD.id=OLD.trash_root AND current_setting('fp.retention_policy',true) IS DISTINCT FROM 'v1')
    EXECUTE FUNCTION guard_legacy_retention();
CREATE TRIGGER protect_legacy_history BEFORE DELETE ON revision
    FOR EACH ROW WHEN (current_setting('fp.retention_policy',true) IS DISTINCT FROM 'v1')
    EXECUTE FUNCTION guard_legacy_retention();
