# Native Files

Status: **Increment 1 done** (accepted at `903bbed`). This PRD holds the shared Files context. [0013-2 sharing and revisions](0013-2-files-sharing-and-revisions.md) and [0013-3 application integration](0013-3-files-application-integration.md) are done. The storage and administration follow-ups are done as [PRD 0047](0047-files-storage-and-administration.md). The open work is [PRD 0048](0048-files-interoperability.md) (Increment 4). Owner directive 2026-12-07 with the storage decision recorded below. Production release remains blocked.

Files is the FuzzyPeanut file management and discovery application. Functional and usability benchmarks are Google Drive, Microsoft OneDrive and Dropbox. It is a native application: a Rust service with application-owned PostgreSQL metadata, a Svelte 5 module mounted by the Shell, the existing design system, Identity, Authorization and signed lifecycle. It does not wrap an existing file manager or object-storage console.

SPECIFICATION §11.1 remains binding: navigation, grid and list views, sorting, filtering, previews, drag-and-drop upload, bulk operations, downloads, trash, restore, versions, favorites, recent files, sharing and quotas. Viewers and editors are discovered by MIME type and declared capability, with a safe preview or download fallback. Acceptance G (open in an installed editor, versions survive restart, revocation affects later access) and J (backup and restore preserve stored files) apply to the completed application.

## Storage decision (owner, 2026-12-07)

- PostgreSQL holds metadata only: folder structure, names, permissions, revision references, checksums, quotas and storage accounting. It is not the content repository.
- Content goes through one narrow, replaceable content-store interface backed by the mature `object_store` library. S3-compatible storage is implemented first.
- S3 access uses the existing operator-approved delivery: secret reference `files-storage-credential` and egress profile `files-object-storage`. There is no controller, Gateway or platform storage-service change. Raw storage credentials never reach browsers.
- Organization-scoped namespaces: every object key is `<prefix>/<sha256(organization)[0..32]>/<blob>/<chunk>`.
- **Local filesystem storage** requires a deployment contract that provisions an isolated writable storage location for one workload. The controller does not offer one today: workloads have read-only roots and no writable volumes. That contract is recorded here as a prerequisite and is not invented in this PRD. NAS-backed deployments are supported now by exposing the NAS through an S3-compatible gateway, such as versitygw's POSIX backend.
- **Qualification storage:** an isolated, disposable, self-hosted S3 service. The evaluation below precedes any proposal of a bundled default. The eventual default installation must not require a paid cloud account or external storage service.

### Self-hosted S3 evaluation (qualification only; not yet a default proposal)

| Candidate | License | Maintenance | Footprint | TLS / interoperability | Note |
| --- | --- | --- | --- | --- | --- |
| **versitygw v1.11.0** (`versity/versitygw@sha256:8319a530…`) | Apache-2.0 | Active vendor-backed releases (Nov 2026) | 38 MB image, single Go binary | Native TLS, S3 multipart, POSIX directory backend | Exposes an ordinary or NAS-mounted directory as S3. **Selected for qualification.** |
| Garage v2.1.0 | AGPL-3.0 | Active community | 12 MB, Rust, Pi-class | No native TLS (needs a proxy); S3 subset | Strong low-resource option; AGPL and TLS proxy weigh against a default. |
| SeaweedFS | Apache-2.0 | Active | 297 MB image, several components | TLS available | Heavier than needed for a household default. |
| MinIO community | AGPL-3.0 | Community edition reduced to source-only maintenance in 2025 | Moderate | Native TLS | Not proposed. |
| Ceph RGW | LGPL | Active | Heavy cluster | Full | Enterprise operator-provided option only. |

Operators may point Files at any S3-compatible endpoint they approve (versitygw over a NAS, Garage behind TLS, Ceph, a cloud bucket). The default bundled-provider decision returns to the owner with resource measurements from qualification.

## Transfer design

- **Gateway constraint:** the Shell Gateway buffers each request body up to 4 MiB within 30 s, and forwards `Range`/`Content-Range` but not `Content-Disposition` or custom headers. S3 multipart requires parts of at least 5 MiB, so browser-to-S3 multipart cannot pass through the Gateway unchanged.
- **Uploads:** chunked and resumable. The browser sends sequential raw chunks of 4,128,768 bytes, each with its SHA-256. Files verifies each digest and writes every chunk as an immutable object, so each step is atomic and survives restarts. A client resumes from the server's `received` offset. Completion commits metadata in one transaction. Cancellation and expiry (24 h) delete uploaded chunks. This keeps the multipart benefits — parallel files, resumption and bounded memory — without S3 part-size coupling. The same layout works unchanged on a future filesystem backend.
- **Integrity:** each chunk's SHA-256 is verified on upload and again while streaming on download. A mismatch aborts the transfer. A file's checksum is SHA-256 over its ordered chunk digests (recorded as `sha256-chunked-4128768`).
- **Downloads** stream chunk by chunk with single-range support. The browser saves through `fetch` to a blob link, and uses the File System Access API for large files where available. `Content-Disposition` is not forwarded by the Gateway.
- **Previews:** Files sniffs content by magic bytes on completion. The Shell CSP (`default-src 'self'`) allows image previews painted to a canvas (PNG, JPEG, GIF, WebP, BMP, ≤ 25 MiB) and UTF-8 text previews (first 1 MiB) rendered as text. Audio, video and PDF previews need a reviewed Gateway or CSP change and are not offered; those files download. SVG and HTML are never rendered. Downloads are served as `application/octet-stream`.
- **Reconciliation:** a background worker deletes chunks of trashed-and-purged blobs, cancelled uploads and expired uploads. It also lists the organization prefixes and removes objects unknown to the metadata after a grace period.

## Increment 1 — Personal file management (qualified; [verification](../../VERIFICATION.md))

**Acceptance (measurable).** Every visible control performs its function.

| ID | Requirement | Verification |
| --- | --- | --- |
| F1-01 | Folder navigation with breadcrumbs. Views and folders use Shell addresses (deep links, reload, browser history); while uploads are running, navigation stays in place because a Shell navigation remounts the module | Browser |
| F1-02 | List and grid views (persisted preference), sorting by name, modified and size with folders first, keyset pagination over large folders | Browser, service (5,000-item folder) |
| F1-03 | Upload one or many files by picker or drag and drop onto the list or a folder; per-file progress, cancellation and retry | Browser, service |
| F1-04 | Chunked resumable upload with per-chunk SHA-256; interrupted uploads resume after a Files restart; expired and cancelled uploads leave no objects | Service |
| F1-05 | Streaming download with range support, verified chunk digests and an identical SHA-256 for a large (≥ 256 MiB) file | Service, browser (small file) |
| F1-06 | Create folders; rename, move and copy files and folders (single and bulk) with conflict, cycle and quota checks | Service, browser |
| F1-07 | Trash, restore (to the original folder or the root, with name conflict resolution) and permanent deletion, with object removal verified in storage | Service, browser |
| F1-08 | Favorites and Recent (opened, uploaded or changed in 30 days) | Service, browser |
| F1-09 | Name search across the member's files, excluding trash | Service, browser |
| F1-10 | Bulk selection (checkbox, shift-range, select all) and bulk move, copy, trash, restore, delete and download | Browser |
| F1-11 | Properties: type, size, location, created, modified, checksum | Browser |
| F1-12 | Safe previews as described above; other types download | Service (sniffing, allowlist), browser |
| F1-13 | Responsive layout at 390 px without horizontal scroll; consistent light and dark themes using design-system tokens | Browser screenshots |
| F1-14 | Security: Authorization on every operation; organization and member isolation; names reject separators, controls, `.`/`..`; storage namespace isolation; per-member storage quota; upload size limits; content-type validation; audit without names or content | Service (negative and cross-tenant tests) |
| F1-15 | Permission withdrawal denies the next request | Service |
| F1-16 | Concurrent transfers and representative performance (listing, search, upload and download throughput, CPU and memory) measured | Service (performance phase) |
| F1-17 | Signed release on isolated Compose and Restricted K3s with operator-delivered storage credential and egress profile, browser check through the signed Shell | Signed qualification |

**Quotas in Increment 1.** A per-member quota from the operator's storage profile (`memberQuotaBytes`, default 10 GiB) counts committed content plus active upload reservations. Quota administration arrives with Increment 2.

## Out of scope for Increment 1

- Cross-application capabilities (Increment 3).
- Audio, video and PDF preview (CSP).
- Local filesystem backend (deployment contract prerequisite).
