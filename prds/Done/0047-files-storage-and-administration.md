# PRD 0047 — Files storage and administration follow-ups

Status: **Done** (2026-12-15). R1, R2 and R4 are implemented and verified in CI (PRs #101, #102, #103); R3 is met by the bundled object storage (owner decision 2026-12-15). The owner recorded these requirements when approving Files integration on 2026-12-07. The [Files PRD](0013-files-native.md) holds the shared context, storage decision and transfer design. Authorized search across shared items is done (Files capabilities C-2). WebDAV, desktop sync and external providers are [PRD 0048](0048-files-interoperability.md). Production qualification is in [PRD 0061](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/prds/Todo/0061-foundation-release-qualification.md).

## Requirements

- **Browser-based quota administration** (required administrative follow-up). It needs a separately permissioned administrative route or capability. Until then operators use `fp-files quota`.
- **Storage object consolidation** into complete objects or storage-native multipart uploads, behind the content-store interface, without raising the Gateway request limit.
- **Local filesystem storage support.** Met by the bundled versitygw POSIX backend; see R3.
- **Media previews:** audio, video and PDF (Gateway or CSP review).

Each requirement ships as its own pull request from `main`.

## R1 — Browser quota administration

Design. Files registers a second route, `administration` (prefix `/api/v1/plugins/org.fuzzypeanut.files/admin`, methods GET and PUT), with its own optional permission `org.fuzzypeanut.files.administer`. The workspace prefix is unchanged. Two platform rules change, narrowly:

- **Registry:** a route may be nested beneath another route of the *same* manifest. A request resolves to the route with the longest matching prefix. Equal prefixes with intersecting methods are still `ROUTE_CONFLICT`, and other plugins' namespaces are unaffected. The nested route is not a second application entry in the Shell.
- **Installation review (Shell):** routes whose permission is optional are never admitted with "Allow members to open". The administrator picks a group for each such route, or none, and grants it later in Application access. The installer grants the installing administrator the Files administration route; members do not get it.

The Gateway already delegates per route, so it asks Authorization for `org.fuzzypeanut.files.administer` on the `administration` route. Files checks the same action and resource with Authorization again on every administrative request. A workspace delegation is refused. The endpoints therefore stay closed even where the administrative route is not approved and the request falls to the workspace route. The browser shows the control only after the service accepts the member. Hiding it is presentation, not enforcement.

| ID | Acceptance criterion (measurable) | Verification |
| --- | --- | --- |
| R1-1 | `GET /admin/quotas` lists members in account-ID order, in keyset pages of at most 100. Every member with stored content, an active reservation or an override appears, with `used`, `reserved`, effective `quota` and `override`. The response also gives the profile default. `member=<id>` returns one account, including one with nothing stored. | Service `administration` |
| R1-2 | `PUT /admin/quota {member, bytes}` sets an override (1 byte to 1 PiB); `bytes: null` restores the default. The member's own `/usage` reflects the change on the next request, and other members are unaffected. Invalid input returns `400 INVALID_REQUEST`. | Service `administration` |
| R1-3 | A limit below current usage refuses new uploads (`507 QUOTA_EXCEEDED`) and deletes nothing: usage and listings are unchanged. | Service `administration` |
| R1-4 | The service returns `403 ACCESS_DENIED` to: a workspace delegation on the administrative endpoints; a member without the administrative entitlement; another organization; and an administrator whose entitlement was withdrawn, on the next request. | Service `administration`, `administration_withdrawn` |
| R1-5 | Each change writes a content-free audit record (`quota.set` or `quota.reset`, with the member ID as target). | Service (audit shape check in `run.sh`) |
| R1-6 | Registry: a nested route of the same plugin validates. An equal prefix with intersecting methods is `ROUTE_CONFLICT`, and a prefix outside the plugin namespace is refused. The longest prefix resolves, and the Shell catalog lists the application once. | Registry unit tests |
| R1-7 | The signed manifest declares `administer` as an optional permission on the nested `administration` route, with its own OpenAPI contract. | `tests/manifest.sh` |
| R1-8 | Browser: the administrator opens Storage administration, finds a member by account ID, sets a limit and returns it to the default. The member sees the new limit in the storage meter and has no administration control. | Browser suite (CI job `files-browser`) |
| R1-9 | The `fp-files quota` command keeps working. | Service `quota_override`, `quota_default` |

## R2 — Storage object consolidation

Design. Browser uploads are unchanged: verified chunks of 4,128,768 bytes, below the Gateway's 4 MiB request limit, which also stays as it is. After completion, a background consolidator writes each ready blob as **one complete object**. It uses the storage-native multipart upload of the `object_store` library, so S3 parts are at least 5 MiB. Each chunk is read back and verified against its recorded SHA-256 before it is written. The blob switches to the object layout in one transaction, and its chunk objects are deleted after that commit.

Reads of consolidated content use ranged GETs and verify every chunk range against its recorded digest, so integrity checking is unchanged. Copies use the store's server-side copy. An interrupted consolidation leaves the blob in the chunk layout: its multipart upload is aborted, and the reconciler removes any partial object.

| ID | Acceptance criterion (measurable) | Verification |
| --- | --- | --- |
| R2-1 | A completed multi-chunk file (≥ 3 chunks) and a single-chunk file are each stored as exactly one object. Their chunk objects are gone from storage within 60 s of completion. | Service |
| R2-2 | Bytes keep an identical SHA-256 before and after consolidation, including for a file of ≥ 256 MiB. This holds for full downloads, single ranges across chunk boundaries, the chunk API, revisions, folder archives and copies. | Service |
| R2-3 | Changing one byte of a consolidated object makes reads of the affected chunk fail with `CONTENT_CORRUPT`. | Service |
| R2-4 | Deleting a consolidated file permanently removes its object. Unreferenced partial objects are reconciled. | Service |
| R2-5 | The upload chunk size and the Gateway request limit are unchanged. | Unit test, service |

## R3 — Local filesystem storage

**Met by the bundled object storage (owner decision, 2026-12-15).** The bundled versitygw provider already stores Files content as ordinary files in a local directory through its POSIX backend, and the same backend serves a NAS-mounted directory ([PRD 0013](0013-files-native.md)). Files keeps one storage path, the S3 content-store interface. No workload gains writable volumes: the controller's read-only roots and the 2026-12-12 persistent-state answer (one database per module plus bundled object storage) are unchanged, and no workload volume contract is built.

## R4 — Media previews

Design.

- **PDF:** pdf.js (Apache-2.0) renders pages to a canvas inside the existing module, with evaluation and scripting disabled. It needs no blob, data, frame or worker source.
- **Audio and video:** a media element cannot send the `X-FP-Organization` header the Gateway requires, so it cannot load the content API directly. Owner decision (2026-12-14, `docs/decisions.md`): the Shell CSP adds `media-src 'self' blob:` and nothing else. The module fetches the verified chunks through the normal authenticated API and plays a blob URL, revoked when the preview closes. Audio and video previews are capped at 25 MiB, like PDF; larger files offer Download only. Signed media URLs are not adopted.

| ID | Acceptance criterion (measurable) | Verification |
| --- | --- | --- |
| R4-1 | PDF files (sniffed as `application/pdf`, ≤ 25 MiB) preview as rendered pages; PDF needs no CSP change. Page navigation works, with no CSP violation and no request outside the origin. | Browser suite |
| R4-2 | Audio and video files (sniffed `audio/*` or `video/*`, ≤ 25 MiB) play in the preview from a `blob:` URL that is revoked when the preview closes. Playback records no CSP violation and no request outside the origin. A larger media file offers Download only. The Shell CSP is exactly `default-src 'self'; media-src 'self' blob:; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'`. | Unit (Files, Gateway), browser suite |
