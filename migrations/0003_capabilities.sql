-- Cross-application capabilities (prds/files-capabilities.md): links to another application's resource and a
-- display-only source label on imported files. Links store only the reference; they have no content or quota.
ALTER TABLE node DROP CONSTRAINT node_kind_check;
ALTER TABLE node ADD CONSTRAINT node_kind_check CHECK (kind IN ('folder','file','link'));
ALTER TABLE node ADD COLUMN target_provider text CHECK (length(target_provider) BETWEEN 1 AND 128),
    ADD COLUMN target_id text CHECK (target_id ~ '^[A-Za-z0-9._:-]{1,128}$'),
    ADD COLUMN target_revision bigint CHECK (target_revision > 0),
    ADD COLUMN source_provider text CHECK (length(source_provider) BETWEEN 1 AND 128),
    ADD COLUMN source_label text CHECK (length(source_label) BETWEEN 1 AND 128);
ALTER TABLE node ADD CONSTRAINT node_link_target CHECK ((kind = 'link') = (target_provider IS NOT NULL AND target_id IS NOT NULL));
ALTER TABLE node ADD CONSTRAINT node_source CHECK ((source_provider IS NULL) = (source_label IS NULL));
ALTER TABLE upload ADD COLUMN source_provider text, ADD COLUMN source_label text;
