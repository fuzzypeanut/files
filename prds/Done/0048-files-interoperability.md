# PRD 0048 — Files increment 4: interoperability

Status: **Done** (2026-12-15). Increment 1 (WebDAV and desktop synchronization, PR #106) and increment 2 (operator-approved S3-compatible external storage, owner decision 2026-12-15, PR #108) are verified in CI. Real desktop clients (D-3) and a real external provider (E-18) are owner gates on the [owner checklist](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/docs/owner-checklist.md). Increment 4 of the [Files PRD](0013-files-native.md), which holds the shared context, storage decision and transfer design.

## Scope

WebDAV, desktop synchronization and external storage providers. These reuse the scoped connected-device credential and operator-approved configuration mechanisms where appropriate.

## Increment 1 — WebDAV and desktop synchronization

### Design

- **Same path as CardDAV and CalDAV.** The [DAV capability](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/contracts/capabilities/dav-v1.md) gains a third protocol, `webdav`. Files declares `org.fuzzypeanut.files.webdav` on its `workspace` route. The Gateway serves `/dav/webdav/` and resolves the provider through the Registry (handoff 1.14), names no plugin, and forwards to `P/dav/<suffix>`. A device presents a connected-device credential (HTTP Basic). Identity binds the delegated proof to the resolved route and to protocol `webdav`. No new authentication path is added.
- **Issuing.** Files shows **Connected devices** and issues a credential after fresh password and authenticator verification, as Contacts and Calendar do. A WebDAV credential's only scope is `personal`, the member's own files (**My files**). Files answers the scope check at `POST P/device-scope`.
- **What a device sees.** The member's My files tree: folders and files, never trash, Office links or items other members shared. Shared-with-me items stay in the web application in this increment. They have no stable place in a single path namespace, because a shared item's name can collide with the member's own.
- **Authorization per request, as in the web application.** Every DAV request carries a fresh delegated proof, which Files verifies with Authorization before it reads or writes anything. Files' JSON API refuses device proofs, and the DAV endpoint refuses proofs that are not WebDAV device proofs. A revoked credential, a disabled account or withdrawn Files access refuses the next request. A transfer already streaming when access is withdrawn is not cut off mid-stream; the browser's chunked transfers stop at their next 4 MiB chunk. That difference is accepted for this increment.
- **Files semantics, not file-system semantics.** DELETE moves the item to the trash, where the web application can restore it. PUT over an existing file adds a revision. MOVE and COPY use the same checks as the web application: names, cycles, quota and the owner's space. A COPY is a server-side copy of the stored content.
- **Transfers.** The Gateway streams WebDAV request and response bodies in both directions. It does not buffer them, so the 4 MiB request limit for the browser API does not apply. Files cuts a PUT body into the same verified 4,128,768-byte chunks as browser uploads and reserves quota chunk by chunk. An upload over quota stops with `507 Insufficient Storage` and leaves nothing behind. An interrupted PUT is cancelled, and its partial content is removed by the existing reconciler. A Content-Length larger than the remaining quota is refused before any content is stored. GET streams verified chunks with single-range support.
- **Locking.** LOCK and UNLOCK are answered, and `DAV: 1, 2` is advertised, because Finder and Windows Explorer mount read-only without them. A lock does not exclude other writers. Concurrent overwrites are kept as revisions. This is stated in the contract rather than implied.
- **Library choice.** `dav-server` 0.12 (Apache-2.0) was evaluated. Its file-system abstraction deletes a collection member by member and copies a collection file by file. That would scatter one deletion across many trash entries, and it would bypass Files' atomic copy and quota reservation. The WebDAV layer is therefore a narrow handler over Files' existing operations. It uses `quick-xml`, as the Contacts and Calendar DAV handlers do.
- **Desktop synchronization** uses standard WebDAV clients. No sync client is built. CI uses rclone. Finder, Windows Explorer and GNOME Files are manual owner gates.

### Acceptance criteria

| ID | Criterion (measurable) | Verification |
| --- | --- | --- |
| W-1 | `OPTIONS` on any DAV path returns `DAV: 1, 2` and an `Allow` header listing exactly OPTIONS, PROPFIND, PROPPATCH, GET, HEAD, PUT, DELETE, MKCOL, COPY, MOVE, LOCK and UNLOCK. | Service `webdav` |
| W-2 | `PROPFIND` with Depth 0 and 1 returns `207` with `resourcetype`, `displayname`, `getcontentlength`, `getcontenttype`, `getetag`, `getlastmodified`, `creationdate`, `supportedlock` and `lockdiscovery`. Hrefs are percent-encoded under `/dav/webdav/`, and collections end in `/`. Unknown requested properties are listed under `404`. `propname` returns names only. `quota-used-bytes` and `quota-available-bytes` (RFC 4331) match `/usage`. Depth infinity, or no Depth header, returns `403` with `propfind-finite-depth`. A missing path returns `404`. | Service `webdav` |
| W-3 | `MKCOL` creates a folder (`201`). It returns `405` when the name exists, `409` when the parent is missing and `415` when a body is sent. Names with spaces, non-ASCII characters and percent signs round-trip, and invalid names (`..`, `\`) are refused. | Service `webdav` |
| W-4 | `PUT` of a new file returns `201`. The content then reads back through `GET` and the JSON content API with an identical SHA-256, including a multi-chunk file (≥ 3 chunks) sent with chunked transfer encoding and no Content-Length. `PUT` over an existing file returns `204` and adds a revision that the revisions API lists; the previous revision stays readable. `If-None-Match: *` on an existing file returns `412`. | Service `webdav` |
| W-5 | `GET` and `HEAD` return the length, `ETag` (equal to the PROPFIND `getetag`) and `Last-Modified`. A single `Range` returns `206` with the exact bytes, including across a chunk boundary. `GET` on a collection returns `405`. | Service `webdav` |
| W-6 | `DELETE` moves a file or folder subtree to the trash as **one** trash entry, which the web API restores. Deleting the root returns `403`. | Service `webdav` |
| W-7 | `MOVE` renames and moves files and folders (`201`, or `204` when it overwrites with `Overwrite: T`; the overwritten item goes to the trash). `Overwrite: F` onto an existing item returns `412`. A folder moved into itself returns `409`. A Destination outside `/dav/webdav/` returns `502`. | Service `webdav`; Gateway unit tests |
| W-8 | `COPY` of a file and of a folder tree (Depth infinity) creates an independent copy with identical content digests and charges the quota. Depth 0 on a folder returns `403`. | Service `webdav` |
| W-9 | `LOCK` returns `200` with an `opaquelocktoken` in `Lock-Token` and `lockdiscovery`. `LOCK` on an unmapped name creates an empty file (`201`). A refresh echoes the token. `UNLOCK` returns `204`. `PROPPATCH` returns `207` with `403` for each property. | Service `webdav` |
| W-10 | Quota: a `PUT` that would exceed the member's quota returns `507`. No file, reservation or stored object is left, whether or not a Content-Length was declared. | Service `webdav_quota` |
| W-11 | Isolation and authorization: no credential, a browser (non-device) proof on the DAV endpoint, a CardDAV device proof, a device proof on the JSON API, another member's or organization's paths, and withdrawn Files access (on the next request) are each refused. Another member's items are never listed, and items shared with the member are not exposed. | Service `webdav`, `webdav_withdrawn` |
| W-12 | Every change writes content-free audit records with the same actions as the web application (`folder.create`, `file.upload`, `file.revise`, `node.move`, `node.rename`, `node.copy`, `node.trash`, `file.download`). | Service (audit shape check in `run.sh`) |
| W-13 | Gateway: `/dav/webdav/` is served only when `FP_WEBDAV_ENABLED=1`, and the provider comes from the Registry with no plugin ID configured. Each path segment must be canonical percent-encoding of a valid name, so dot segments, encoded `/`, empty segments, controls and queries are refused. Only the listed methods and headers are forwarded, and bodies stream in both directions. | Gateway unit tests |
| W-14 | Identity issues, lists, uses and revokes credentials with protocol `webdav`, kept separate from CardDAV and CalDAV credentials. | Identity unit tests; complete-suite `webdav` phase |
| W-15 | The signed Files manifest provides `org.fuzzypeanut.files.webdav` 1.0.0 on the `workspace` route. | `tests/manifest.sh` |
| D-1 | Desktop sync with rclone (CI): copy a local tree (nested folders, names with spaces and non-ASCII characters, an empty file and a multi-chunk file) to Files. `rclone check --download` then reports no differences. After a local edit, a deletion and a new file, `rclone sync` leaves Files matching the local tree, the edited file has two revisions, and the deleted file is in the trash. A second, empty local directory synchronized down matches byte for byte. | `tools/installer/tests/webdav-sync.sh` between the complete-suite `webdav` and `webdav_revoke` phases, through the installed Gateway with a real connected-device credential. Device proofs live at most 5 seconds, so rclone runs only against the installed stack. |
| D-2 | In the complete suite, Files' Connected devices issues a WebDAV credential after fresh verification, shown once. Revocation in Files makes the device's next WebDAV request fail with `401`. | Complete-suite `webdav` and `webdav_revoke` phases |
| D-3 | Real desktop clients — Windows Explorer, macOS Finder and GNOME Files — mount, browse, upload, rename and delete. | Manual owner gate ([owner checklist](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/docs/owner-checklist.md)) |

### Traceability

| ID | Implementation | Test |
| --- | --- | --- |
| W-1 to W-12 | `components/files/src/dav.rs`, refactored shared operations in `nodes.rs` and `transfer.rs`, migration `0006` | `components/files/tests/files.py` phases `webdav`, `webdav_quota`, `webdav_withdrawn`; CI job `service (files)` |
| W-13 | `components/gateway/src/carddav.rs` (DAV forwarding, now three protocols) | `cargo test` in CI job `unit (gateway)` |
| W-14 | `components/identity/src/devices.rs`, migration `0023` | `unit (identity)`; installer `clean-install` |
| W-15 | `components/files/package.py` | `components/files/tests/manifest.sh`; CI job `frontend (files)` |
| D-1, D-2 | `components/files/web/Devices.svelte`; `tools/installer/tests/suite-browser.mjs` phases `webdav` and `webdav_revoke`; `tools/installer/tests/webdav-sync.sh` (rclone), run by `qualify.sh` and `helm.sh` | Installer workflow `clean-install` (Compose) and `helm` (Restricted K3s), AMD64 and ARM64 |
| D-3 | — | [Owner checklist](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/docs/owner-checklist.md) |

## Increment 2 — External storage providers

Owner decision (2026-12-15, [decisions](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/docs/decisions.md#files-external-storage-owner-directed-2026-12-15)): option A, **operator-approved external storage, limited to S3-compatible destinations** (for example Backblaze B2, Wasabi or MinIO). Member-added credentials (option B), consumer cloud drives (option C) and WebDAV-backed mounts are deferred. Before the decision the options were: A, operator-approved S3 or WebDAV mounts (recommended); B, member-added WebDAV or S3 with member credentials, which needs an SSRF-hardened outbound policy and per-member key custody; C, OAuth consumer drives, which are vendor-specific adapters and conflict with "no mandatory SaaS"; D, defer entirely.

### Design

- **The operator approves destinations; nobody else names one.** Files requests a second egress profile, `files-external-storage`, and a second secret reference, `files-external-storage-credential`. Both use the delivery that `files-object-storage` already uses. The destination document is `{"destinations": [{"id", "name", "endpoint": {"host", "port"}, "bucket", "region"?, "prefix"?, "ca"?}]}`, with at most 16 destinations. The credential is `{"<id>": {"accessKeyId", "secretAccessKey"}}`, with exactly one entry per destination. Connections use HTTPS only. Without `ca`, Mozilla's public roots are trusted (`webpki-root-certs`); with `ca`, only that certificate authority is. A missing or empty document means no destinations. An invalid one stops Files at startup, as an invalid primary destination does. No administrator or member request carries a URL, host or credential, so there is no SSRF surface. An administrator chooses only among the operator's destination IDs.
- **Network.** On Compose the profile is the `files-external` network. It is internal, and so reaches nothing, unless the installation was made with `FP_FILES_EXTERNAL_STORAGE=1`. On Helm the policy `fp-egress-profile-files-external-storage` exists only with `filesExternalStorage.enabled`. It admits public addresses on TCP 443, plus `filesExternalStorage.privatePorts` (default 443 and 9000) on any `filesExternalStorage.privateCidrs` (for example a NAS running MinIO). Otherwise the workload's default-deny egress applies. `suite.sh files-external-storage FILE` validates the operator's destinations and credentials, writes both inputs and restarts Files, on Compose and Helm.
- **External folders.** The organization administrator, on the administration route, creates an *external folder*: a name, an approved destination and a quota. The administrator then grants viewer or editor access to account IDs or group IDs. The folder is a top-level Files folder whose owner is the folder itself, not a member. Members reach it through grants, so it appears in **Shared with me**. The existing access resolution (`nodes::access`, with inherited and group grants) authorizes every operation, exactly as for a shared native folder. A group grant takes effect only for a group the operator admitted for Files sharing.
- **Content stays in Files' format.** A blob records its store (`blob.store`: none for the primary store, otherwise the destination ID). It is written under `<prefix>/<organization hash>/<blob>/` in the destination bucket, as in the primary store. Files keeps names, structure, revisions and chunk digests in PostgreSQL. The bucket is therefore not browsable as named files, and existing bucket content is not imported. The prefix must be dedicated to this installation, because the reconciler removes unreferenced objects under it after a day.
- **Behaviour of external folders compared with native folders:**

| Aspect | External folder |
| --- | --- |
| Quota | The folder's own quota, set by the administrator. Content in it never counts toward a member's quota. |
| Revisions | As native: every upload over a file adds a revision; the default retention (25 revisions) applies. |
| Trash | None. `POST /nodes/trash` returns `409 NO_TRASH`. Editors delete permanently with `POST /nodes/delete`, and the content is removed from the bucket. |
| Sharing | Only the administrator grants access. Members cannot share items inside, and cannot rename, move or trash the folder itself. |
| Copy and move | Copies into or out of the folder stream the verified chunks between stores and are charged to the destination's owner. Moves across the boundary are refused (`CROSS_OWNER_MOVE`), as between members. |
| Previews, downloads, archives, search, favorites, recent | As native. |
| WebDAV | Not visible: WebDAV shows only the member's own files, as with other shared items. |
| Integrity | As native: every read verifies each chunk against its digest in PostgreSQL, so an object altered at the provider fails with `502 CONTENT_CORRUPT`. Files does not encrypt content; the provider's encryption at rest applies. |
| Outage or denied egress | Requests touching that folder's content fail with `503 STORAGE_UNAVAILABLE`. Native folders and Files' readiness are unaffected. |
| Removal | Deleting the external folder removes its grants and queues its content for deletion from the bucket. If the operator withdraws a destination, its folders' content becomes unavailable, and nothing is deleted. |

### Acceptance criteria

| ID | Criterion (measurable) | Verification |
| --- | --- | --- |
| E-1 | The signed manifest requests the egress profile `files-external-storage` and the secret `files-external-storage-credential`. The administration route allows GET, POST, PUT and DELETE. | `tests/manifest.sh` |
| E-2 | Destination loading: no document or an empty list yields no destinations. A destination without a credential, a credential without a destination, a duplicate or malformed ID, an invalid host, bucket or prefix, an unknown field and more than 16 destinations are each refused. | `cargo test` in CI job `unit (files)` |
| E-3 | `GET /admin/external` lists the operator's destinations (ID and name only) and the organization's external folders, with destination, quota, usage and grants. `POST /admin/external` creates a folder. `PUT /admin/external` changes its quota. `DELETE /admin/external` removes it. A destination ID the operator did not approve returns `400 UNKNOWN_DESTINATION`. A body naming an endpoint, host, bucket or credential returns `400 INVALID_REQUEST`. | Service `external` |
| E-4 | Every external-folder administration endpoint returns `403 ACCESS_DENIED` to a workspace delegation, to a member without the administrative entitlement and to another organization. Each change writes a content-free audit record. | Service `external`; audit shape check in `run.sh` |
| E-5 | A member without a grant gets `404`, and the folder is absent from their Shared with me. An account grant gives viewer or editor access with inheritance. An admitted group grant gives access to the group's current members. Withdrawing a grant denies the next request. Another organization never sees the folder. | Service `external` |
| E-6 | Content uploaded into an external folder is stored under the destination's bucket and prefix, and nothing new appears in the primary bucket. It downloads identically, including ranges, chunked reads and consolidation into one object. | Service `external` |
| E-7 | Quota: uploads are charged to the folder's quota (`507 QUOTA_EXCEEDED` beyond it), and the uploading member's `/usage` is unchanged. | Service `external` |
| E-8 | Revisions: an upload over an external file adds a revision, and earlier revisions download and restore. | Service `external` |
| E-9 | Trash: `POST /nodes/trash` on an item in an external folder returns `409 NO_TRASH` and changes nothing. `POST /nodes/delete` by an editor removes it permanently, and its objects leave the bucket. Viewers cannot delete. | Service `external` |
| E-10 | Members cannot share inside an external folder (`404`). They cannot rename, move or trash its root (`403`). | Service `external` |
| E-11 | A copy from My files into an external folder, and from it back to My files, is byte-identical and charged to the destination. A move across the boundary returns `400 CROSS_OWNER_MOVE`. | Service `external` |
| E-12 | WebDAV `PROPFIND` of the member's root does not list external folders. | Service `external` |
| E-13 | One altered byte in an external object fails that chunk's read with `502 CONTENT_CORRUPT`. | Service `external` |
| E-14 | Egress denial: a folder on an approved destination that Files' network does not admit fails uploads and downloads with `503 STORAGE_UNAVAILABLE`, and stores nothing. Native folders and readiness keep working. | Service `external` (test-only `denied` destination) |
| E-15 | Deleting an external folder removes its grants and node tree, and its content leaves the bucket. | Service `external` |
| E-16 | Delivery: on Compose the installer binds `files-external-storage` to the internal `files-external` network and delivers an empty destination list and credential; an update from the previous revision still succeeds. Helm delivers both in the application Secret and labels the Pod for the profile, and renders the egress policy only when enabled. `suite.sh files-external-storage` validates and applies an operator file, and Files restarts with it: on Compose a test-only S3-compatible server on the `files-external` network is approved, offered as an external folder, and stores and returns a file. | Installer workflow jobs `clean-install` (`tools/installer/tests/qualify.sh`, browser phase `external`), `upgrade` and `helm` (`tools/installer/tests/helm.sh`) |
| E-17 | Browser: the administrator creates an external folder and grants a member access. The member sees it in Shared with me, marked as external storage, uploads into it, and is offered permanent deletion instead of the trash. | Browser suite (CI job `files-browser`) |
| E-18 | A real external provider (for example Backblaze B2 or Wasabi) works as a destination. | Manual owner gate ([owner checklist](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/docs/owner-checklist.md)) |

### Traceability

| ID | Implementation | Test |
| --- | --- | --- |
| E-1 | `components/files/package.py`, `files-admin.openapi.json` | `components/files/tests/manifest.sh`; CI job `frontend (files)` |
| E-2 | `components/files/src/store.rs` (`external`) | `cargo test`; CI job `unit (files)` |
| E-3 to E-15 | `components/files/src/external.rs`, `store.rs`, `transfer.rs`, `nodes.rs`, `consolidate.rs`, `worker.rs`, `groups.rs`, migration `0007` | `components/files/tests/files.py` phase `external`, run by `run.sh`; CI job `service (files)` |
| E-16 | `tools/installer/configure.py`, `suite.sh`, `kubernetes.sh`, `components/deploy/helm/suite/templates/access.yaml`, `values.yaml`; the signed harnesses under `components/files/tests/signed`, `components/mail/tests/signed/files-interop.sh` and `components/deploy/owner-dev-files.*` bind the new inputs | `tools/installer/tests/qualify.sh`, `helm.sh`, `suite-browser.mjs` phase `external`; installer workflow jobs `clean-install`, `upgrade`, `helm` |
| E-17 | `components/files/web/External.svelte`, `Admin.svelte`, `Files.svelte` | `components/files/tests/ui/browser.mjs`; CI job `files-browser` |
| E-18 | — | [Owner checklist](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/docs/owner-checklist.md) |

Done when: increment 1 is CI-verified and E-1 to E-17 pass in CI. E-18 and D-3 are owner gates.
