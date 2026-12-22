# PRD 0013-2 — Files increment 2: sharing and revision management

Status: **Done.** Increment 2 of the [Files PRD](0013-files-native.md), which holds the shared context. Signed `1.0.0-dev.2` qualified on isolated Compose and Restricted K3s; integrated into main at `498f544` and deployed in owner-dev ([verification](../../VERIFICATION.md#increment-2-traceability)). The follow-ups the owner recorded at integration are [PRD 0047](0047-files-storage-and-administration.md) (done).

## Increment 2 — Sharing and revision management (qualified; [verification](../../VERIFICATION.md))

Owner approval 2026-12-07 accepted Increment 1 at `903bbed` for private controlled development. It also provisionally approved VersityGW as the bundled development storage provider, subject to further licensing, security, ARM64 and operational qualification. Independently provisioned S3-compatible storage stays supported.

**Access model.**

- **Effective access:** the owner has full access. Otherwise a member gets the strongest grant on the item or on any folder above it, whether granted individually or to one of their current groups.
- **Inheritance:** grants on a folder apply to everything inside it.
- **Groups:** group membership is checked on each request through the scoped Authorization group contract, exactly as Mail uses it. Only groups the operator admits for Files can receive grants.
- **Ownership and quota:** shared items stay in the owner's space. Content an editor adds counts against the owner's quota.
- **What each role can do:**
  - Viewers read, preview, download, copy into their own files and download folders.
  - Editors can also create, upload, rename, move within the owner's space, trash items inside the shared folder (into the owner's trash) and upload or restore versions.
  - Only owners share, manage their trash, and trash or move the shared item itself.
- **What a recipient sees:** the path starts at the topmost shared folder, so nothing above it is disclosed.

| ID | Requirement | Verification |
| --- | --- | --- |
| F2-01 | Individual and group sharing of files and folders as viewer or editor; unadmitted groups refused | Service, browser |
| F2-02 | Server-enforced viewer and editor permissions on every operation | Service |
| F2-03 | Shared with me listing only the topmost shared items; recipient paths start at the shared folder | Service, browser |
| F2-04 | Inherited folder access with defined effective access | Service |
| F2-05 | Withdrawal (individual or group membership) denies the next request, including archive downloads | Service, browser |
| F2-06 | Revision history: new versions upload resumably; earlier versions download | Service, browser |
| F2-07 | Version restoration adds a revision that reuses stored content | Service, browser |
| F2-08 | Quota administration: operator per-member overrides (`fp-files quota set ORG MEMBER BYTES\|default`); usage counts every retained revision's content once | Service |
| F2-09 | Retention controls: each member's trash retention (1–365 days) and kept versions (1–100, optional age), applied in the background; the current version always stays | Service, browser |
| F2-10 | Authorized folder downloads as bounded streaming ZIP archives (at most 10,000 items and 2 GiB) that exclude trash and expire after one hour | Service, browser |
| F2-11 | Increment 1 functionality preserved | Service, browser, signed |

**Quota administration through the operator, not the browser.** The Registry rejects a second route nested under the Files prefix with overlapping methods. A browser-administered quota UI would need either a separately permissioned route outside that prefix or an administrative capability, and both are platform contract changes. Operators administer quotas with the Files command, using the migration credentials, as they do for migrations. The default stays in the storage profile. Members see their usage and limit.

**Storage consolidation (tracked, not implemented).** The chunk-object layout is accepted temporarily behind the content-store interface. A large file currently becomes many 4 MiB objects. A future consolidation can assemble complete objects, or use storage-native multipart uploads where the backend supports them, without changing the API or metadata contracts. It would run server-side after verified upload, so the Gateway request limit stays unchanged. Resumable transfers, checksums, integrity verification, cancellation, orphan reconciliation and consistent recovery must hold across that change.
