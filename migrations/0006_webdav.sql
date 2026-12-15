-- PRD 0048: uploads arriving as WebDAV PUT bodies. They share the upload table, so an interrupted one is reconciled
-- like any other, but they are not offered to the browser for resumption.
ALTER TABLE upload ADD COLUMN origin text NOT NULL DEFAULT 'browser' CHECK (origin IN ('browser','webdav'));
