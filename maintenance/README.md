# Files retained-data maintenance

An uninstall with its data kept preserves everything. This directory deletes one organization's Files data for good,
with the Registry's purge protocol and the platform's data-owner worker (`components/deploy/data-owner`).

Install `purge.sql` once as the Files database migrator. Grant a separately provisioned maintenance login access to
the database, `USAGE` on `fp_retained` and `EXECUTE` on `fp_retained.purge(text,text,text,text)`, and no table
privileges. The runtime role must have no access to this schema. For a later release, apply only the
`CREATE OR REPLACE FUNCTION` statement again; the grants stay.

The data owner registers one live scope for the organization in `fp_retained.files_scope`, prepares and confirms the
purge in the Registry after the organization's uninstall and cleanup, checks the confirmed plan and records its hash in
`fp_retained.files_purge_grant`. A held scope cannot be purged.

## Two passes

Metadata is in the database and content is in object storage, which the database cannot reach.

1. The first run of `components/deploy/data-owner/purge.sh` deletes all of the organization's rows and marks its
   content for removal. From then on nothing can be read. If there was content, the function answers
   `fp.retained-purge.v1/waiting/<number>`, the worker signs nothing and ends with an error. This is expected.
2. The Files service removes the marked content from storage, and each record only after its content.
3. Run the same command again. When no record is left, the function answers `deleted` and the worker signs the receipt.

So a receipt says that every content that Files had recorded was removed from storage. It does not cover:

- **Backups and object versions.** A bucket that keeps versions or is copied elsewhere keeps the content by its own rules.
- **Objects without a record**, for example after a database was restored from a backup. The service looks for them
  every hour and removes those older than a day.

Files must run for the second step. If no organization uses it any more, or an external destination with content is no
longer approved, the answer stays `waiting`. Start Files with this database again, or approve the destination again.

The function also deletes the organization's audit records in the Files database. The installation's own limits for
retention (the empty scope), the platform's audit and other applications' data stay.
