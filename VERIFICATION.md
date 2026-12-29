# Files verification

Acceptance rows are F1-01 to F1-17 (Increment 1) and F2-01 to F2-11 (Increment 2) in the [Files PRD](prds/Done/0013-files-native.md).

- **Service:** `bash tests/compat.sh pinned service` runs the Files image against:
  - disposable PostgreSQL over TLS;
  - the real Authorization service with synthetic proofs;
  - versitygw v1.11.0 (test-only, Apache-2.0) over TLS, with a POSIX backend on a disposable volume.

  Inputs are mounted at the controller's delivery paths. [Results](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/docs/evidence/files/service-suite.txt).
- **Load:** `FP_TEST_SUITE=hostile bash tests/run.sh`, part of the service suite, sends 48 hostile requests at once while an ordinary member goes on working. Files runs with the memory limit that `package.py` declares, must not be restarted or ended for memory, must answer the member in time, and must still have all its database connections. The limits it relies on (places for content in transfer, archives and listings in preparation) are counted in each process: while an update runs two instances, each has its own memory and its own count, so a member can briefly have twice as many.
- **Listings:** `FP_TEST_SUITE=listing bash tests/run.sh`, part of the service suite, changes folders while a WebDAV client reads their listing.
- **Connections, depth and purge:** `FP_TEST_SUITE=connections`, `depth` and `purge`, also part of the service suite. After requests that were given up, all database connections must still work at the same time. Folders are limited to 250 levels, and deeper ones from an earlier version are deleted with their content. [`maintenance/purge.sql`](maintenance/README.md) must delete one organization from every table, must stop at a table it does not know, and must not answer `deleted` before the content is gone, with the service stopped as after the last organization's uninstallation.
- **Browser:** `bash tests/compat.sh pinned browser`. Chromium drives the built signed-entry bundle in a fixture host that serves the Shell's Content-Security-Policy and mount contract, including the remount on navigation. Requests reach the real service and storage. This is not the signed Shell. [Results](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/docs/evidence/files/browser-suite.txt) · [Screenshots](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/docs/evidence/files/increment-1/)
- **Unit:** `cargo test` in the build image covers names, numbering, cursors, previews, sniffing, ranges and storage configuration.
- **Signed:** `FP_FILES_QUAL_K3S=1 bash tests/signed/qualify.sh` uses an isolated Compose project `fp-files-qual-<id>` on loopback ports 38443 and 38444, plus a disposable Restricted K3s node, using this checkout and the platform revision in `compat/suite.json`.

## Increment 1 traceability

| ID | Evidence |
| --- | --- |
| F1-01 | Browser: breadcrumb navigation through Shell addresses. |
| F1-02 | Browser: list and grid views. Service: sorting with folders first; 5,000-item folder listed through keyset pages. |
| F1-03 | Browser: multi-file picker upload, drop onto a folder, progress, cancellation. |
| F1-04 | Service: chunk digests, out-of-order and corrupt chunks refused; resume after a Files restart; expired and cancelled uploads removed from storage. |
| F1-05 | Service: 256 MiB round trip with an identical SHA-256, ranges, verified chunked reads. Browser: 9 MiB download. |
| F1-06 | Service and browser: create, rename, move and copy (single and bulk) with conflict, cycle and quota checks. |
| F1-07 | Service and browser: trash, restore to the folder or My files, delete forever and empty trash, with storage removal verified on the volume. |
| F1-08, F1-09 | Service and browser: favorites, Recent and search with literal wildcards. |
| F1-10, F1-11 | Browser: Shift-range and toggle selection, bulk actions, properties with checksum. |
| F1-12 | Service: content sniffed from bytes; SVG and HTML stored and previewed only as text. Browser: canvas image and text previews. |
| F1-13 | Browser: 390 px without horizontal scroll; light and dark screenshots. |
| F1-14 | Service: Authorization on every route; cross-member and cross-organization denial; traversal names refused; organization-scoped namespaces; quota and size limits; metadata-only database; content-free append-only audit. |
| F1-15 | Service: withdrawal denies the next request. |
| F1-16 | Service: performance phase (see measurements below). |
| F1-17 | Signed qualification on isolated Compose and Restricted K3s (see Signed releases). |

## Increment 2 traceability

The service suite runs against the real Authorization service with scoped group membership. The operator admits `files-team` for Files in `org-first`; `other-team` is not admitted; and a policy revision removes a member from the group mid-run. [Screenshots](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/docs/evidence/files/increment-2/)

| ID | Evidence |
| --- | --- |
| F2-01 | Service: individual viewer and editor grants; admitted group grant; unadmitted group refused with `GROUP_NOT_ADMITTED`. Browser: share dialog. |
| F2-02 | Service: viewers are refused create, upload, rename, revise, trash and restore-version (`PERMISSION_DENIED`). Editors are refused moving items out of the owner's space (`CROSS_OWNER_MOVE`) and trashing the shared folder. Non-owners get 404 for sharing management and the owner's trash. |
| F2-03 | Service: Shared with me lists only the topmost shared item; a recipient's path starts at the shared folder. Browser: read-only shared folder under "Shared with me". |
| F2-04 | Service: a grant on a folder gives access three levels down; content added by an editor counts against the owner's quota. |
| F2-05 | Service: removing an individual grant, or a group membership through an Authorization policy revision, denies the next request and clears Shared with me, Favorites and Recent. An archive download stops at the next chunk. Browser: removal from the share dialog takes effect on the recipient's next load. |
| F2-06, F2-07 | Service: resumable new-version uploads; download of a named revision; restore with optimistic revisions; restoring reuses stored content (usage unchanged). Browser: upload new version, download and restore from version history. |
| F2-08 | Service: the `fp-files quota set/show` operator command with an override for one member, then a reset to the profile default. |
| F2-09 | Service: settings validation; keeping one revision prunes older revisions and removes their content from storage; trash past the member's retention is purged by the reconciler. Browser: settings dialog. |
| F2-10 | Service: valid ZIP (`zipfile.testzip`) with folder entries and verified file content, trash excluded, readable by viewers, refused for files and outsiders. Browser: "Download as ZIP". |
| F2-11 | Service: every Increment 1 check still passes. Browser: all Increment 1 flows still pass. |

## Cross-application capabilities traceability

Contract commit `8f668ba` ([specification](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/prds/Done/files-capabilities.md)). Evidence: [service](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/docs/evidence/files/capabilities/service-suite.txt) (40 checks), [browser](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/docs/evidence/files/capabilities/browser-suite.txt) (32 checks), [manifest](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/docs/evidence/files/capabilities/manifest.txt) and [screenshots](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/docs/evidence/files/capabilities/). Migration `0003` adds links and source labels.

| ID | Verification |
| --- | --- |
| C-1 | Service `capabilities`: browse, search and resolve shapes, references and access. Service `capabilities_withdrawn`: `404` on the next request after a group membership is withdrawn and after an individual share is withdrawn. |
| C-2 | Service: owned, individually shared and group-shared results inside shared folders; never unshared entries; `location` stops at the topmost share; keyset pages. Browser: search results. |
| C-3 | Service: no content or quota, numbered names, editors only, same-organization targets only, copy, move, trash and restore, omitted from archives and content reads. |
| C-4 | Service: the source label is validated, stored and returned; imports into a shared folder are charged to the owner and numbered. Browser: the export's source is shown in Properties. |
| C-5 | `tests/manifest.sh`: provided declarations, no consumed ones and the signed `office-editors` extension point (platform PRD 0043), with the Files copy byte-identical to `contracts/capabilities/office-resources.openapi.json`. Every earlier suite check passes with no contributing editor. |
| C-6 | Browser, against the clearly identified in-memory Office fixture in `tests/ui/host.py` (Documents contributing; Spreadsheets contributing but unavailable): Office view, link, New document, Open as document (verified chunk import), Save a copy (digest-verified export), search groups, not-available targets and unbound behavior. Real Office providers, Mail and signed qualification (C-7 to C-9) are not done. |
| C-7 | Mail-owned, on `prd/mail-native`: Attach from Files and Save to Files, verified through both signed applications in one organization on isolated Compose (`components/mail/tests/signed/files-interop.sh`). The recipient's mailbox and Files' content API confirmed identical SHA-256 digests; a file trashed between listing and transfer was refused; sending granted no access to the original. See `components/mail/VERIFICATION.md`. |

**Reconciled with main `aaf12b9`** (merge `00f1e94`, fixes `41073a5`). Public Styling, recipient discovery and the sharing controls are preserved. Self-shares are rejected before the recipient directory check. The suites now run Authorization's recipient broker with a clearly identified Identity stub, and the browser suite uses the recipient picker. Service suite: 40 PASS. Browser suite: 32 PASS. [Evidence](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/docs/evidence/files/reconciled-aaf12b9)

**Office link privacy and contract errors** (`51564ec`, `ae27477`, `2d81595`). A link's stored name is an alias the member assigns, never provider metadata. Files' own flows (Add to My files, New document, Open as) now store a neutral alias such as "Linked document", numbered when repeated, instead of the provider's title. The title is shown only from a fresh resolution that the provider authorizes for the viewer, and earlier answers are discarded before each listing. Files search, duplicate numbering and stored names therefore disclose nothing about the target. Malformed query strings now return the versioned `INVALID_REQUEST` JSON error instead of axum's plain-text 400. Link content reads were already `404 NOT_FOUND`, identical to missing and unreadable entries. The 400 seen in the Office qualifications came from a probe that read `link.id`, which is undefined (the identifier is `reference.id`). Upload completion audits inside its transaction, so a committed file is never reported as failed. Service suite: 41 PASS. Browser suite: 32 PASS. [Evidence](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/docs/evidence/files/office-privacy)

Signed verification with the real Documents, Spreadsheets and Presentations providers, Mail and a second member is recorded in `components/mail/VERIFICATION.md` (Files and Office interoperability). A folder shared with the member showed only aliases as Not available, with no title in listings, search or page text. That held before any grant, after an individual Documents grant was revoked, after office-team membership was withdrawn and after in-page navigation. Requests naming another organization were denied without metadata.

## PRD 0047 traceability

Criteria are in [PRD 0047](prds/Done/0047-files-storage-and-administration.md). CI runs the service suite (`service (files)`), the browser suite (`files-browser`, screenshots uploaded as an artifact), the manifest check (`frontend (files)`) and the Registry unit tests (`unit (registry)`).

| ID | Evidence |
| --- | --- |
| R1-1 to R1-5 | Service phases `administration` and `administration_withdrawn`; the audit shape check at the end of `run.sh`. |
| R1-6 | Registry `manifest::tests::nested_routes_are_allowed_and_equal_prefixes_conflict` and `routing::tests::the_longest_matching_prefix_resolves_and_equal_lengths_are_ambiguous`. |
| R1-7 | `tests/manifest.sh`. |
| R1-8 | Browser suite: "an administrator set and cleared a member’s limit in the browser". |
| R1-9 | Service phases `quota_override` and `quota_default`. |

## Signed releases

**`1.0.0-dev.2` (Increment 2):**

- Candidate `sha256:f4c5819d47d5878aef0619b9975faa0d50eac96a497d182a8d6c8ac27c7e2b6f`, OCI image `sha256:7d9ffa7cc9fb1471d2430fc8fc5e84a9b2dc4e2d08039323e63fe5d4d55fcab2`.
- Passed on isolated Compose and Restricted K3s at `4916b40`, with migration `0002` applied by the controller: [results](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/docs/evidence/files/signed/qualification.txt) (31 checks) · [screenshots](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/docs/evidence/files/signed/).
- The run repeated every `1.0.0-dev.1` check. It also exercised version upload, history and restore and a folder ZIP download through the real Shell on both targets.

**`1.0.0-dev.1` (Increment 1):**

- Candidate `sha256:f960f3186bdf44ca9a83c696a96c2b0819e8026fe1fb4a1dc7afdfe5dc0f140d`, accepted at `903bbed`.
- On both targets it covered Registry verification, fail-closed controller refusals, read-only input delivery, storage-only egress, mTLS readiness requiring database and storage, native enrollment, the Files flows through the Shell, organization-scoped objects and persistence across workload replacement.
- K3s also covered RBAC, kubelet holding the Pod without its Secret, Secret mode 0440, the egress-profile NetworkPolicy and the Helm-installed Shell.

## PRD 0047 R2 traceability (storage object consolidation)

Criteria are in [PRD 0047](prds/Done/0047-files-storage-and-administration.md#r2--storage-object-consolidation). CI runs the service suite (`service (files)`). Migration `0005` adds the blob layout.

| ID | Evidence |
| --- | --- |
| R2-1 | Service `consolidation`: a four-chunk and a single-chunk file each end as one `object` in their blob directory on the versitygw volume. |
| R2-2 | Service `consolidation`: full downloads, four ranges (including ones across chunk boundaries), every chunk, a copy (server-side, an `object` at once), and revision 1 after a new version. Service `archives` zips content consolidated by then. Service `performance`: the 256 MiB file after consolidation has an identical SHA-256. |
| R2-3 | Service `consolidation`: one flipped byte gives `502 CONTENT_CORRUPT` for that chunk only. |
| R2-4 | Service `consolidation`: permanent deletion removes the objects. The orphan sweep (`resumed`) still reconciles unreferenced objects. Interrupted multipart uploads are recorded and aborted (`multipart`, `multipart_at`). |
| R2-5 | Unit `consolidate::tests::parts_meet_the_multipart_minimum_and_uploads_stay_below_the_gateway_limit`. |
| Restored backups | Service suite `restored` (`FP_TEST_SUITE=restored`): content whose chunks or complete object are missing, because the backup's database and storage are from different moments of a consolidation, is read and copied from the other place with the same SHA-256 check. Chunks whose record names an object are consolidated again once the content has been read; until then they stay as they are. Permanent deletion removes them too. |
| Two instances | Service suite `overlap` (`FP_TEST_SUITE=overlap`): two instances on one database and storage consolidate 900 single-chunk files and delete some of them. Every remaining file reads completely, and nothing else is left in storage. Before that, eight times, both instances find the complete object of a restored record missing, because the first loses its claim while storage is paused: the chunks, the only copy, stay. |

## Persistent owner-dev deployment

- Signed `1.0.0-dev.2` (the same candidate and OCI image as above) was regression-qualified on Compose and Restricted K3s at the merged baseline: [results](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/docs/evidence/files/signed/qualification-merged.txt).
- Installed into `owner-contacts` with `owner-dev.sh files` at Registry generation 111. Existing application data was fingerprinted before and after the rollout and preserved.
- [`tests/owner-dev.mjs`](tests/owner-dev.mjs) ran against the loopback Shell with three temporary synthetic accounts. It covered navigation across all seven applications and these Files workflows: folders, upload and download, resumable transfer, sharing with an individual and a group, inherited access, withdrawal of both grants, version restore, trash restore, quota enforcement, the ZIP archive, and persistence across Files workload and storage provider restarts: [evidence](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/docs/evidence/files/owner-dev/verification.txt).

## PRD 0047 R4 traceability

Criteria are in [PRD 0047](prds/Done/0047-files-storage-and-administration.md). CI runs the browser suite as `files-browser` (screenshots uploaded as an artifact).

| Criterion | Verification |
| --- | --- |
| R4-1 | Unit: `preview()` offers `pdf` for `application/pdf` up to 25 MiB; PDF bytes are sniffed as `application/pdf`. Browser: a generated two-page vector PDF uploads, previews as "Page 1 of 2" with a painted canvas, Next shows "Page 2 of 2", and the page records no CSP violation, page error or request outside the origin. pdf.js runs on the main thread (no worker, no WebAssembly, no font faces), so it needs no CSP change. |
| R4-2 | Gateway unit `shell_csp_tests::the_shell_and_its_assets_carry_the_exact_policy`: the Shell page and its assets carry exactly `default-src 'self'; media-src 'self' blob:; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'`. Files unit: `audio/*` and `video/*` up to 25 MiB preview as `audio`/`video`, larger ones do not; WAV and WebM bytes are sniffed. Browser (test host mirrors that CSP): a generated WAV tone and a browser-recorded WebM clip play from `blob:` URLs, each revoked when its preview closes; a 26 MiB WAV offers Download only; no CSP violation, page error or external request. |

## PRD 0048 traceability (WebDAV and desktop sync)

Criteria are in [PRD 0048](prds/Done/0048-files-interoperability.md).

| Criterion | Verification |
| --- | --- |
| W-1 to W-12 | Service suite phases `webdav`, `webdav_quota` and `webdav_withdrawn` against Files with synthetic device proofs: PROPFIND, GET and HEAD with ranges, PUT with revisions and conditional headers, MKCOL, COPY, MOVE, DELETE to the trash, LOCK and UNLOCK, PROPPATCH refusal, encoded names, shared items not exposed, quota `507` for declared and streamed bodies with the reservation released, and withdrawal of access. Files unit tests cover paths, hrefs, destinations, PROPFIND bodies and multistatus responses. |
| W-13 | Gateway unit tests: WebDAV requests resolve the `webdav` provider, the method and header lists, encoded path validation and Destination confinement. |
| W-14 | Identity unit `webdav_is_a_separate_device_protocol`; the complete-suite `webdav` phase issues a real credential. |
| W-15 | `tests/manifest.sh`: the manifest provides `org.fuzzypeanut.files.webdav` 1.0.0 with the workspace route contract. |
| D-1, D-2 | Installer `clean-install` and `helm`: the browser issues a credential in Files' Connected devices, `tools/installer/tests/webdav-sync.sh` synchronizes a tree with rclone through the Gateway and back, the `webdav_revoke` phase checks revisions and trash in the Files API, then revokes and gets `401`. |
| D-3 | Manual: [owner checklist](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/docs/owner-checklist.md#client-interoperability). |

## PRD 0048 increment 2 traceability (external storage)

Criteria are in [PRD 0048](prds/Done/0048-files-interoperability.md#increment-2--external-storage-providers). The service suite's test-only `fixture-external` destination is a second bucket on the disposable versitygw server; `denied` names a host Files' test network cannot reach.

| Criterion | Verification |
| --- | --- |
| E-1 | `tests/manifest.sh`: the secret reference, egress profile and administration route methods. |
| E-2 | Unit `store::tests::external_destinations_are_operator_approved_and_complete` (CI job `unit (files)`). |
| E-3 to E-15 | Service suite phase `external`: administration and its refusals, grants to accounts and an admitted group, storage only in the destination bucket and prefix (also after consolidation), the folder's quota, revisions, no trash, sharing and root restrictions, cross-store copies and refused moves, WebDAV invisibility, one altered byte refused as `CONTENT_CORRUPT`, `503 STORAGE_UNAVAILABLE` for the unreachable destination with native folders unaffected, and removal from the bucket. |
| E-16 | Installer `clean-install`: `suite.sh files-external-storage` approves a test-only S3-compatible server on the `files-external` network, and the browser phase `external` stores and reads back a file in an external folder on it. `upgrade`: an update from the previous revision, which gains the new network and approval, still succeeds. `helm`: Files' Secret holds both new inputs, its Pod carries the profile label, and no external-storage policy exists by default. |
| E-17 | Browser suite (`files-browser`): an administrator creates an external folder and grants a member, who sees it marked in Shared with me, uploads into it and is offered permanent deletion. |
| E-18 | Manual: [owner checklist](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/docs/owner-checklist.md#client-interoperability). |

## Measurements (service suite, AMD64 development host)

Recorded in the [service evidence](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/docs/evidence/files/service-suite.txt). These are from a single run with the signed image. They include the test client's TLS, Authorization checks per request, SHA-256 verification and the S3 round trip. These are development-host figures, not capacity claims. ARM64 and Raspberry Pi-class measurements are not done.
