-- Native Files metadata (prds/files-native.md). Content lives in the operator-approved object store;
-- this database holds structure, names, content references, checksums and storage accounting only.

-- Immutable content of one file revision, stored as ordered chunk objects.
CREATE TABLE blob (
    id uuid PRIMARY KEY,
    organization text NOT NULL,
    owner uuid NOT NULL,
    size bigint NOT NULL CHECK (size >= 0),
    chunk_size integer NOT NULL CHECK (chunk_size > 0),
    chunks integer NOT NULL CHECK (chunks >= 0),
    -- SHA-256 over the ordered chunk digests.
    checksum bytea CHECK (checksum IS NULL OR length(checksum) = 32),
    state text NOT NULL CHECK (state IN ('uploading','ready','deleting')),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX blob_deleting ON blob (created_at) WHERE state = 'deleting';

CREATE TABLE chunk (
    blob uuid NOT NULL REFERENCES blob(id) ON DELETE CASCADE,
    seq integer NOT NULL CHECK (seq >= 0),
    size integer NOT NULL CHECK (size > 0),
    sha256 bytea NOT NULL CHECK (length(sha256) = 32),
    PRIMARY KEY (blob, seq)
);

CREATE TABLE node (
    organization text NOT NULL,
    owner uuid NOT NULL,
    id uuid PRIMARY KEY,
    parent uuid REFERENCES node(id) ON DELETE CASCADE,
    kind text NOT NULL CHECK (kind IN ('folder','file')),
    name text NOT NULL CHECK (length(name) BETWEEN 1 AND 255 AND name !~ '[/\\[:cntrl:]]' AND name NOT IN ('.','..')),
    name_key text NOT NULL,
    revision bigint NOT NULL DEFAULT 1,
    blob uuid REFERENCES blob(id),
    size bigint NOT NULL DEFAULT 0,
    content_type text NOT NULL DEFAULT '',
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    updated_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    -- Set on every node of a trashed subtree; trash_root names the node the member trashed.
    trashed_at timestamptz,
    trash_root uuid,
    CHECK ((kind = 'file') = (blob IS NOT NULL))
);
CREATE UNIQUE INDEX node_name ON node (organization, owner, coalesce(parent, '00000000-0000-0000-0000-000000000000'::uuid), name_key)
    WHERE trashed_at IS NULL;
CREATE INDEX node_children ON node (parent, kind, name_key, id) WHERE trashed_at IS NULL;
CREATE INDEX node_roots ON node (organization, owner, kind, name_key, id) WHERE parent IS NULL AND trashed_at IS NULL;
CREATE INDEX node_trash ON node (organization, owner, trashed_at) WHERE trashed_at IS NOT NULL AND id = trash_root;
CREATE INDEX node_trash_root ON node (trash_root) WHERE trash_root IS NOT NULL;
CREATE INDEX node_owner ON node (organization, owner, name_key);
CREATE INDEX node_blob ON node (blob);

-- Resumable uploads. Chunks are written as objects as they arrive; completion commits a node.
CREATE TABLE upload (
    id uuid PRIMARY KEY,
    organization text NOT NULL,
    actor uuid NOT NULL,
    parent uuid REFERENCES node(id) ON DELETE CASCADE,
    name text NOT NULL,
    size bigint NOT NULL CHECK (size >= 0),
    blob uuid NOT NULL REFERENCES blob(id),
    received bigint NOT NULL DEFAULT 0,
    -- Sniffed from the first chunk's magic bytes; the browser's claim is never trusted.
    content_type text NOT NULL DEFAULT '',
    expires_at timestamptz NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX upload_expiry ON upload (expires_at);
CREATE INDEX upload_owner ON upload (organization, actor);

-- Committed content plus active upload reservations, per member.
CREATE TABLE usage (
    organization text NOT NULL,
    owner uuid NOT NULL,
    used bigint NOT NULL DEFAULT 0 CHECK (used >= 0),
    reserved bigint NOT NULL DEFAULT 0 CHECK (reserved >= 0),
    PRIMARY KEY (organization, owner)
);

CREATE TABLE favorite (
    organization text NOT NULL,
    actor uuid NOT NULL,
    node uuid NOT NULL REFERENCES node(id) ON DELETE CASCADE,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (organization, actor, node)
);

CREATE TABLE recent (
    organization text NOT NULL,
    actor uuid NOT NULL,
    node uuid NOT NULL REFERENCES node(id) ON DELETE CASCADE,
    at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (organization, actor, node)
);
CREATE INDEX recent_order ON recent (organization, actor, at DESC);

-- Identifiers and outcomes only; never names, paths or content.
CREATE TABLE files_audit (
    id bigserial PRIMARY KEY,
    organization text NOT NULL,
    actor uuid NOT NULL,
    action text NOT NULL,
    target uuid,
    outcome text NOT NULL,
    at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX files_audit_owner ON files_audit (organization, actor, at DESC);

DO $$
DECLARE
    -- The runtime role: <database>_r when the deployment controller provisioned the database (PRD 0031),
    -- otherwise <database>_runtime for a database the operator provisioned with provision-db.sh.
    runtime name := coalesce((SELECT rolname FROM pg_roles WHERE rolname = current_database() || '_r'),
                             current_database() || '_runtime');
BEGIN
    EXECUTE format('REVOKE UPDATE, DELETE ON files_audit FROM %1$I', runtime);
END $$;
