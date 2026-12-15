-- PRD 0047 R2: each ready content blob is consolidated from its upload chunks into one complete object.
-- layout says where its bytes are; the chunk rows keep every chunk's digest, which reads still verify.
ALTER TABLE blob ADD COLUMN layout text NOT NULL DEFAULT 'chunks' CHECK (layout IN ('chunks', 'object'));
-- Set when the layout becomes 'object' and cleared once the chunk objects are deleted.
ALTER TABLE blob ADD COLUMN stale_chunks boolean NOT NULL DEFAULT false;
-- The storage-native multipart upload in progress, so an interrupted one is aborted rather than left behind.
ALTER TABLE blob ADD COLUMN multipart text;
ALTER TABLE blob ADD COLUMN multipart_at timestamptz;
CREATE INDEX blob_consolidation ON blob (created_at) WHERE layout = 'chunks' AND state = 'ready' AND purpose = 'content';
CREATE INDEX blob_stale_chunks ON blob (id) WHERE stale_chunks;
-- A blob that could not be consolidated (for example a chunk failing its check) waits before it is retried.
ALTER TABLE blob ADD COLUMN consolidate_after timestamptz;
