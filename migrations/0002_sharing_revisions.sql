-- Files Increment 2 (prds/files-native.md): sharing, revisions, quota administration, retention, archives.

-- Every file keeps its revisions; node.blob is the current one. Restoring adds a revision that reuses a blob.
CREATE TABLE revision (
    node uuid NOT NULL REFERENCES node(id) ON DELETE CASCADE,
    number integer NOT NULL CHECK (number > 0),
    blob uuid NOT NULL REFERENCES blob(id),
    size bigint NOT NULL,
    content_type text NOT NULL,
    created_by uuid NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (node, number)
);
CREATE INDEX revision_blob ON revision (blob);
INSERT INTO revision (node, number, blob, size, content_type, created_by, created_at)
    SELECT id, 1, blob, size, content_type, owner, updated_at FROM node WHERE kind = 'file';

-- Temporary folder archives are blobs too, but never count toward quota.
ALTER TABLE blob ADD COLUMN purpose text NOT NULL DEFAULT 'content' CHECK (purpose IN ('content','archive'));
CREATE INDEX blob_usage ON blob (organization, owner) WHERE state = 'ready' AND purpose = 'content';
-- Stored bytes are computed from ready content blobs; only reservations are tracked incrementally.
ALTER TABLE usage DROP COLUMN used;

-- Grants on a file or folder apply to everything inside it.
CREATE TABLE node_grant (
    node uuid NOT NULL REFERENCES node(id) ON DELETE CASCADE,
    actor uuid NOT NULL,
    role text NOT NULL CHECK (role IN ('viewer','editor')),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (node, actor)
);
CREATE INDEX node_grant_actor ON node_grant (actor);
CREATE TABLE node_group_grant (
    node uuid NOT NULL REFERENCES node(id) ON DELETE CASCADE,
    organization text NOT NULL,
    group_id text NOT NULL CHECK (length(group_id) BETWEEN 1 AND 128 AND group_id !~ '[[:cntrl:][:space:]]'),
    role text NOT NULL CHECK (role IN ('viewer','editor')),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (node, group_id)
);
CREATE INDEX node_group_grant_group ON node_group_grant (organization, group_id);

-- Operator quota overrides per member; otherwise the storage profile's default applies.
CREATE TABLE quota (
    organization text NOT NULL,
    owner uuid NOT NULL,
    bytes bigint NOT NULL CHECK (bytes > 0),
    PRIMARY KEY (organization, owner)
);

-- Each member's retention choices.
CREATE TABLE retention (
    organization text NOT NULL,
    actor uuid NOT NULL,
    trash_days integer NOT NULL DEFAULT 30 CHECK (trash_days BETWEEN 1 AND 365),
    keep_revisions integer NOT NULL DEFAULT 25 CHECK (keep_revisions BETWEEN 1 AND 100),
    revision_days integer CHECK (revision_days BETWEEN 1 AND 3650),
    PRIMARY KEY (organization, actor)
);

CREATE TABLE archive (
    id uuid PRIMARY KEY,
    organization text NOT NULL,
    actor uuid NOT NULL,
    -- Access to the source folder is checked again on every download of the archive.
    node uuid NOT NULL,
    blob uuid NOT NULL REFERENCES blob(id),
    name text NOT NULL,
    expires_at timestamptz NOT NULL
);
CREATE INDEX archive_expiry ON archive (expires_at);

-- Uploads charge the owner of the destination; an upload may replace a file as its next revision.
ALTER TABLE upload ADD COLUMN owner uuid;
UPDATE upload SET owner = actor;
ALTER TABLE upload ALTER COLUMN owner SET NOT NULL;
ALTER TABLE upload ADD COLUMN replace uuid REFERENCES node(id) ON DELETE CASCADE;
