# Files

Native FuzzyPeanut file management ([PRD](../../prds/Done/0013-files-native.md)). A Rust service owns its PostgreSQL metadata: folders, names, content references, checksums and storage accounting. File content is stored as verified chunk objects in operator-approved S3-compatible storage, under an organization-scoped namespace. A Svelte 5 module mounts in the Shell.

## Increment 1

- Folder navigation with breadcrumbs, list and grid views, and sorting with folders first.
- Uploads by picker or drag and drop: multiple files, per-file progress, cancellation and retry.
- Chunked, resumable uploads with a SHA-256 for each chunk. After an upload completes, Files consolidates its chunks into one complete object with the store's native multipart upload, verifying every chunk first (PRD 0047). Reads still verify each chunk's digest.
- Verified downloads; large files save straight to disk where the browser supports it.
- New folder, rename, move, copy, trash, restore, delete forever and empty trash, individually and in bulk.
- Favorites, Recent, name search and properties (including the content checksum).
- Safe previews: images painted to a canvas, UTF-8 text shown as text, PDF pages rendered to a canvas by pdf.js on the main thread, and audio and video up to 25 MiB played from a revoked-on-close blob URL of the verified chunks. Other types download.
- Per-member quota, with responsive light and dark layouts.

## Increment 2

- Sharing files and folders with people (account ID) or operator-admitted groups, as viewer or editor. Access inherits into folders, and withdrawal applies on the next request.
- Office items, when Documents, Spreadsheets or Presentations are installed before Files: create one from a folder or link an existing one, then open it in its editor. Files stores only a reference and a neutral name such as "Linked document". It shows the title only after the owning application confirms the viewer's access, and sharing a folder never shares the Office items linked in it.
- The optional `org.fuzzypeanut.files.resources` capability ([contract](files-resources.openapi.json)) for Mail: attaching stored files and saving received attachments, under the member's current access.
- A Shared with me view.
- Version history with new-version uploads, downloads of earlier versions, and restore.
- Each member's retention for the trash and for versions.
- Folder downloads as bounded ZIP archives.
- Operator quota overrides, set with the Files command:

```bash
docker run --rm --network <database network> -v <operator dir>:/bootstrap:ro -e FP_DATABASE_URL_FILE=/bootstrap/files-url \
  <files image> quota set <organization> <member account ID> <bytes>|default
docker run … quota show <organization>
```

## Storage administration (PRD 0047)

Members who hold `org.fuzzypeanut.files.administer` on the separately permissioned `administration` route see **Storage administration**. There they list members' usage and limits, find a member by account ID, and set a limit or return it to the default. The service checks that permission with Authorization on every request and refuses workspace access. At installation, the administrator chooses which group, if any, receives the route. The suite installer grants it to the installing administrator. The `quota` command below remains available to operators.

## Operator inputs

The deployment controller delivers them read-only:

- `secretRefs: [files-storage-credential]` at `/run/fp/application/secrets/files-storage-credential`. JSON: `{"accessKeyId": "…", "secretAccessKey": "…"}`.
- `egressProfiles: [files-object-storage]` at `/run/fp/application/egress/files-object-storage.json`. JSON: `{"endpoint": {"host": "storage", "port": 7070}, "ca": "<PEM>", "bucket": "fuzzypeanut-files", "region": "us-east-1", "prefix": "files", "memberQuotaBytes": 10737418240}`. TLS is required.

Without both inputs Files does not start. Readiness requires both the database and the storage bucket. Browsers never receive storage credentials.

## Not yet implemented

- Cross-application capabilities (Increment 3; [proposed contracts](../../prds/Done/files-capabilities.md)).
- WebDAV, sync and external providers (Increment 4).
- Local filesystem storage: this needs a provisioned writable storage location, a deployment contract not yet defined.
