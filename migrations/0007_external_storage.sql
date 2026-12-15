-- PRD 0048 increment 2: external folders on operator-approved S3-compatible destinations.
-- An external folder is a top-level folder node whose id is also its owner, so everything stored in it is charged to
-- the folder and members reach it only through grants. The destination is an ID from the operator's
-- files-external-storage document; no URL or credential is ever stored here.
CREATE TABLE external_folder (
    id uuid PRIMARY KEY,
    organization text NOT NULL,
    destination text NOT NULL CHECK (destination ~ '^[a-z0-9][a-z0-9-]{0,39}$'),
    quota_bytes bigint NOT NULL CHECK (quota_bytes > 0),
    created_by uuid NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX external_folder_organization ON external_folder (organization, created_at);
-- Where a blob's objects are: NULL for the primary store, otherwise the destination ID.
ALTER TABLE blob ADD COLUMN store text CHECK (store ~ '^[a-z0-9][a-z0-9-]{0,39}$');
