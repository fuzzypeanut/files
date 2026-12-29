-- Apply transactionally as the Files migration role. The shared data-owner worker signs the Registry receipt only
-- for the answer "deleted", which this function gives when no content of the organization is left in storage.
BEGIN;
CREATE SCHEMA fp_retained;
REVOKE ALL ON SCHEMA fp_retained FROM PUBLIC;

CREATE TABLE fp_retained.files_scope (
    organization text NOT NULL,
    scope_id text NOT NULL,
    held boolean NOT NULL DEFAULT false,
    retired_at timestamptz,
    PRIMARY KEY (organization, scope_id)
);
CREATE UNIQUE INDEX files_one_live_scope
    ON fp_retained.files_scope (organization) WHERE retired_at IS NULL;

CREATE TABLE fp_retained.files_purge_grant (
    plan_hash text PRIMARY KEY CHECK (plan_hash ~ '^[A-Za-z0-9_-]{43}$'),
    organization text NOT NULL,
    scope_id text NOT NULL,
    approved_by name NOT NULL DEFAULT session_user,
    approved_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    completed_at timestamptz,
    completed_by name,
    FOREIGN KEY (organization, scope_id) REFERENCES fp_retained.files_scope
);
REVOKE ALL ON ALL TABLES IN SCHEMA fp_retained FROM PUBLIC;

CREATE OR REPLACE FUNCTION fp_retained.purge(plan text, org text, plugin text, scope text)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    approved fp_retained.files_purge_grant%ROWTYPE;
    target fp_retained.files_scope%ROWTYPE;
    relation name;
    remains boolean;
    waiting bigint;
    -- Every base table of the public schema belongs to exactly one list below. A table in none of them stops the
    -- purge before it deletes anything, so a later migration cannot be forgotten: its rows would otherwise remain
    -- while the receipt reports a complete deletion. Keep these lists in step with the migrations.
    organization_tables constant text[] := ARRAY[
        'archive', 'external_folder', 'favorite', 'files_audit', 'node', 'node_group_grant', 'quota', 'recent',
        'retention', 'retention_notice', 'retention_request', 'upload', 'upload_completion', 'usage'];
    -- Keyed by "scope", which holds the organization. The empty scope is the installation's and is kept.
    scope_tables constant text[] := ARRAY['retention_policy_request', 'retention_protection', 'retention_policy'];
    -- Deleted with the row they belong to (ON DELETE CASCADE): a node, or the content record for "chunk".
    dependent_tables constant text[] := ARRAY['chunk', 'node_grant', 'revision'];
    -- One record for each content in storage. It is deleted after the content was removed.
    content_tables constant text[] := ARRAY['blob'];
    -- Of the installation, not of one organization.
    kept_tables constant text[] := ARRAY['_sqlx_migrations'];
BEGIN
    IF plugin IS DISTINCT FROM 'org.fuzzypeanut.files' THEN
        RAISE EXCEPTION 'purge application denied';
    END IF;
    -- The empty scope is the installation's; no organization has an empty identifier.
    IF org = '' THEN
        RAISE EXCEPTION 'purge organization must not be empty';
    END IF;

    SELECT * INTO approved FROM fp_retained.files_purge_grant
        WHERE plan_hash = plan FOR UPDATE;
    IF NOT FOUND OR (approved.organization, approved.scope_id) IS DISTINCT FROM (org, scope) THEN
        RAISE EXCEPTION 'purge scope or owner authorization denied';
    END IF;

    SELECT * INTO STRICT target FROM fp_retained.files_scope
        WHERE organization = org AND scope_id = scope FOR UPDATE;
    IF approved.completed_at IS NOT NULL THEN
        -- A receipt lost after commit can be recovered without touching any
        -- data created under a later, independently authorized scope.
        RETURN 'fp.retained-purge.v1/deleted/' || plan;
    END IF;
    IF target.held OR target.retired_at IS NOT NULL THEN
        RAISE EXCEPTION 'scope held or already retired';
    END IF;

    -- Before deleting anything, every public base table must be accounted for.
    FOR relation IN
        SELECT table_name FROM information_schema.tables
        WHERE table_schema = 'public' AND table_type = 'BASE TABLE'
    LOOP
        IF NOT relation = ANY (organization_tables || scope_tables || dependent_tables || content_tables || kept_tables) THEN
            RAISE EXCEPTION 'purge list is missing table %', relation;
        END IF;
    END LOOP;

    -- Registry withdrawal and fenced cleanup precede owner authorization. Fail and retry if another transaction is
    -- writing these tables; the locks are held through commit.
    FOREACH relation IN ARRAY organization_tables || scope_tables || dependent_tables || content_tables LOOP
        EXECUTE format('LOCK TABLE public.%I IN SHARE ROW EXCLUSIVE MODE NOWAIT', relation);
    END LOOP;

    -- The minimum times of the trash and of versions are for members. The confirmed plan ends them.
    PERFORM set_config('fp.retention_policy', 'v1', true);

    -- A table that refers to another one comes before it.
    DELETE FROM public.upload WHERE organization = org;
    DELETE FROM public.upload_completion WHERE organization = org;
    DELETE FROM public.archive WHERE organization = org;
    DELETE FROM public.favorite WHERE organization = org;
    DELETE FROM public.recent WHERE organization = org;
    DELETE FROM public.node_group_grant WHERE organization = org;
    DELETE FROM public.node WHERE organization = org;
    DELETE FROM public.external_folder WHERE organization = org;
    DELETE FROM public.usage WHERE organization = org;
    DELETE FROM public.quota WHERE organization = org;
    DELETE FROM public.retention WHERE organization = org;
    DELETE FROM public.retention_notice WHERE organization = org;
    DELETE FROM public.retention_request WHERE organization = org;
    DELETE FROM public.files_audit WHERE organization = org;
    DELETE FROM public.retention_policy_request WHERE retention_policy_request.scope = org;
    DELETE FROM public.retention_protection WHERE retention_protection.scope = org;
    DELETE FROM public.retention_policy WHERE retention_policy.scope = org;

    -- Nothing can be read any more. The content itself is removed by `remove-content` or a running Files service, which
    -- then deletes its record.
    -- Content that was being written can have one more chunk in storage than was recorded.
    UPDATE public.blob SET state = 'deleting',
            chunks = greatest(chunks, (SELECT count(*) + 1 FROM public.chunk WHERE chunk.blob = blob.id))
        WHERE organization = org AND state = 'uploading';
    UPDATE public.blob SET state = 'deleting' WHERE organization = org AND state = 'ready';

    -- Nothing of the organization may remain in any purged table.
    FOREACH relation IN ARRAY organization_tables LOOP
        EXECUTE format('SELECT EXISTS (SELECT 1 FROM public.%I WHERE organization = $1)', relation)
            INTO remains USING org;
        IF remains THEN RAISE EXCEPTION 'purge did not remove the complete scope'; END IF;
    END LOOP;
    FOREACH relation IN ARRAY scope_tables LOOP
        EXECUTE format('SELECT EXISTS (SELECT 1 FROM public.%I WHERE scope = $1)', relation)
            INTO remains USING org;
        IF remains THEN RAISE EXCEPTION 'purge did not remove the complete scope'; END IF;
    END LOOP;

    -- No receipt while content is in storage: the worker signs only "deleted". The same call is then repeated.
    SELECT count(*) INTO waiting FROM public.blob WHERE organization = org;
    IF waiting > 0 THEN
        RETURN 'fp.retained-purge.v1/waiting/' || waiting;
    END IF;

    UPDATE fp_retained.files_scope SET retired_at = clock_timestamp()
        WHERE organization = org AND scope_id = scope;
    UPDATE fp_retained.files_purge_grant SET completed_at = clock_timestamp(), completed_by = session_user
        WHERE plan_hash = plan;
    RETURN 'fp.retained-purge.v1/deleted/' || plan;
END;
$$;
REVOKE ALL ON FUNCTION fp_retained.purge(text,text,text,text) FROM PUBLIC;
COMMIT;
