# Files

[The pre-1.0 architecture pause](https://github.com/fuzzypeanut/fuzzypeanut/issues/246) limits new builds
and release checks to Linux AMD64. The release workflow sets `FP_RELEASE_ARCHITECTURES=amd64`.
The default release tools still require both architectures. After stable 1.0, restore the ARM64
runner and required checks, remove the override, and qualify both architectures before advertising ARM64.
Single-architecture staging accepts only development and CI versions. Stable releases still require both archives.

Native FuzzyPeanut file management ([PRD](prds/Done/0013-files-native.md)). A Rust service owns its PostgreSQL metadata: folders, names, content references, checksums and storage accounting. File content is stored as verified chunk objects in operator-approved S3-compatible storage, under an organization-scoped namespace. A Svelte 5 module mounts in the Shell.

This is a native application of [FuzzyPeanut](https://github.com/fuzzypeanut/fuzzypeanut). It was split from `components/files` of the platform repository with its history (PRD 0052, step 4) and follows the layout of the [plugin template](https://github.com/fuzzypeanut/plugin-template-rust) (application option), keeping its existing source layout. This repository owns all Files changes, migrations, packaging and application tests. The platform consumes a pinned revision through the plugin lifecycle (PRD 0052 R-5 to R-7).

## Develop and test

You need Docker (with Compose), bash, git and tar. Everything else runs in pinned containers.

```bash
docker build -t fp-files:dev .                        # backend: static musl binary in a scratch image
docker build -t fp-files-web:dev -f Web.Dockerfile .  # frontend: /dist/main.js in a scratch image
bash tests/compat.sh                 # unit, manifest, service and browser suites against the pinned platform
bash tests/compat.sh pinned service  # or one suite: service (unit, manifest, service) or browser
bash tests/compat.sh latest          # the same against the latest platform
bash tools/licenses.sh               # license policy; regenerates THIRD_PARTY_LICENSES.md
```

The Rust SDK (`Cargo.toml`) and the design system (`Web.Dockerfile`) come from the platform repository at the exact commit pinned in [compat/suite.json](compat/suite.json), until they are published at the beta (PRD 0052 D-3). `tests/compat.sh` fails if the three pins differ. CI builds both images on AMD64 with an image-contents check, runs the license policy, DCO and public-history checks, and runs the service and browser suites against the pinned platform on Linux AMD64 on every pull request, and against the latest platform weekly. Every compatibility bug becomes a regression test under `tests/compat/` here and in each other repository involved.

Run `bash tests/signed/qualify.sh` here to stage and activate a signed Files package in a disposable Compose project. Set `FP_FILES_QUAL_K3S=1` to also exercise the Helm deployment on a disposable Restricted K3s node. The test requires jq, the Docker containerd image store and free loopback ports 38443 and 38444. The K3s test starts a privileged node container. The harness fetches only the pinned platform services and their fixtures, resolves the platform's exact standalone fp-auth revision and builds Files from this checkout. It uses synthetic data and leaves owner-dev untouched.

## Releasing

A release is a signed package plus a signed **source**: a static tree (`index.json` and `blobs/sha256/`) that FuzzyPeanut installations add to install and upgrade Files from ([sources v1](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/contracts/sources/v1.md)), in the formats of [PRD 0040](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/prds/Todo/0040-official-container-distribution.md). The backend image (`Dockerfile`) is built for AMD64 into one OCI index by digest, with an SBOM and provenance attestation, and its license notices and Trivy report attached as referrers. The binary is built with `cargo auditable`, so it embeds its Rust dependency list and the Trivy scan checks those crates (the release fails if Trivy sees none). `package.py` signs the manifest, which binds the image digest, the frontend module (`Web.Dockerfile`) and the contracts. All steps are in `tools/release.sh` (adapted from the [Rust plugin template](https://github.com/fuzzypeanut/plugin-template-rust)); skill `release` describes cutting one.

On every pull request and on `main`, the Release workflow runs them as a **dry run**: test-only keys made in the job, a throwaway local registry, two releases (the second carrying the first forward), and the result kept only as workflow artifacts. Its `install` job then installs the platform pinned in `compat/suite.json` with the platform's own installer on AMD64, and, in the Administrative Shell, adds the dry-run source, trusts its publisher key, uninstalls the installer's own Files with its data kept, and installs this release (`tests/install.sh`, CI only). Files' route must store and read back a folder and a file through the Gateway, and its module must mount. The Trivy scan fails on any HIGH or CRITICAL finding except the owner-approved, expiring entries in `tools/trivy-exceptions.txt` (none today); the release refuses an entry without an `exp:` date or past it, and the log lists every suppressed finding.

Official publication waits for the beta (PRD 0052 D-3). Local qualification uses disposable test keys. When publishing starts, a `v*` tag on a green `main` commit runs the real path: the image to GHCR by digest with its referrers, the package signed with the `FP_PUBLISHER_KEY` secret (key ID `org.fuzzypeanut.release-1`, or the variable `FP_PUBLISHER_KEY_ID`) and the source index with `FP_INDEX_KEY`, the source tree on GitHub Pages (or the variable `FP_SOURCE_URL`), and a GitHub release whose notes hold the values operators confirm. Once `FP_RELEASE_ENABLED` is `true`, a weekly run re-signs the index, which expires after 30 days. A version is never reused.

**Rotating keys.** A new publisher key needs a new key ID (`FP_PUBLISHER_KEY_ID`), and operators must trust it before the first release it signs; keep the old key trusted while installations still run versions it signed. A new index key changes the source's fingerprint, so operators must add the source again, and the release fails until the published index is removed or re-signed by hand.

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
- Office items, when Documents, Spreadsheets or Presentations contributes to the signed `org.fuzzypeanut.files.office-editors` extension point ([contract](office-editors.schema.json)) and the member may use it: create one from a folder or link an existing one, then open it in its editor. Files stores only a reference and a neutral name such as "Linked document". It shows the title only after the owning application confirms the viewer's access, and sharing a folder never shares the Office items linked in it. The editors require Files and Files requires none of them, so it shows no Office view without a contribution (platform PRD 0043). An editor release or Shell without this contract also shows none: update Files, the Shell and the editors together.
- The optional `org.fuzzypeanut.files.resources` capability ([contract](files-resources.openapi.json)) for Mail: attaching stored files and saving received attachments, under the member's current access.
- A Shared with me view.
- Version history with new-version uploads, downloads of earlier versions, and restore.
- Members see their own trash and version choices, the limits set by each administrator and which level set their quota.
  Tightening a deletion deadline requires confirmation of the affected members and items. Files shows affected members a notice and preserves the earlier protection for seven days.
  An administrator's minimum number of days for older versions wins over the version count. No version younger than that is deleted for exceeding the count.
  Files can therefore keep more versions than the count allows, and they use the member's quota.
  External folders are outside every inherited limit, this minimum included. They have their own quota and always keep the newest 25 versions of each file.
  Quota reductions limit new uploads and leave stored content intact. Files keeps settings v1 retry records for seven days.
  Once a record expires, the original revision still prevents applying the same change again.
  Clients of the older `/settings` form can send the returned `ETag` as `If-Match` to avoid overwriting concurrent edits.
  During an upgrade or rollback, the database rejects a dev.10 deletion that could violate a current or still-protected
  minimum. The old worker reports `FILES_UNAVAILABLE` and stops that cleanup pass. Manual deletion of protected trash
  can also fail on the old build. Use the current build to resume policy-aware cleanup.
- Folder downloads as bounded ZIP archives.
- Operator quota overrides, set with the Files command:

```bash
docker run --rm --network <database network> -v <operator dir>:/bootstrap:ro -e FP_DATABASE_URL_FILE=/bootstrap/files-url \
  <files image> quota set <organization> <member account ID> <bytes>|default
docker run … quota show <organization>
```

A member override can exceed the organization default. When the server sets a maximum,
both the command and the administration page reject larger overrides. Existing overrides
remain stored and apply again when the server relaxes its maximum.

## Storage administration (PRD 0047)

Open **Files → Storage administration** to manage individual quotas and external folders. Both appear in the organization's settings, or under Server settings for a single workspace. The editor retains its own access check. A settings grant alone cannot open storage records. Diagnosis shows the effective quota and whether a member has an override, even if a server cap applies. It shows only whether the organization has any external folders.

Upgrade the platform Registry, Gateway and Shell to support the application editor declaration before admitting this package.

To let existing storage administrators manage Files limits for their organization, first upgrade every Authorization replica to a version supporting `organization_settings_grants`. Allow `platform.settings.organization.manage` in the server and organization ceilings. This makes the platform permission grantable in the organization. The ceilings alone grant it to nobody. Review existing grants first, since raising a ceiling can make an earlier grant effective.

Use Authorization's `install-policy` to add the following entry to the organization's `organization_settings_grants` array, preserving existing members, groups, directory and entitlements.

```json
{
  "plugin": "org.fuzzypeanut.files",
  "settings": { "routeId": "workspace", "action": "org.fuzzypeanut.files.workspace" },
  "administration": { "routeId": "administration", "action": "org.fuzzypeanut.files.administer" }
}
```

The binding checks the existing administration route on each request. It grants no server settings or member diagnosis access. Removing the route grant withdraws that administrator's delegated access. Removing the binding leaves existing quotas and stored limits intact. Remove the binding before downgrading Authorization because earlier releases reject this policy field.

Members who hold `org.fuzzypeanut.files.administer` on the separately permissioned `administration` route see **Storage administration**. There they list members' usage and limits, find a member by account ID, and set a limit or return it to the default. They also create **external folders** on the operator's approved destinations, set each folder's limit, give accounts or admitted groups viewer or editor access, and delete folders (PRD 0048 increment 2). Members see an external folder in Shared with me; it has no trash. The service checks that permission with Authorization on every request and refuses workspace access. At installation, the administrator chooses which group, if any, receives the route. The suite installer grants it to the installing administrator. The `quota` command below remains available to operators.

## Operator inputs

The deployment controller delivers them read-only:

- `secretRefs: [files-storage-credential]` at `/run/fp/application/secrets/files-storage-credential`. JSON: `{"accessKeyId": "…", "secretAccessKey": "…"}`.
- `egressProfiles: [files-object-storage]` at `/run/fp/application/egress/files-object-storage.json`. JSON: `{"endpoint": {"host": "storage", "port": 7070}, "ca": "<PEM>", "bucket": "fuzzypeanut-files", "region": "us-east-1", "prefix": "files", "memberQuotaBytes": 10737418240}`. TLS is required.

- `secretRefs: [files-external-storage-credential]` and `egressProfiles: [files-external-storage]` (PRD 0048 increment 2), at `/run/fp/application/secrets/files-external-storage-credential` and `/run/fp/application/egress/files-external-storage.json`: the operator-approved S3-compatible destinations for external folders, `{"destinations": [{"id", "name", "endpoint": {"host", "port"}, "bucket", "region"?, "prefix"?, "ca"?}]}` (at most 16), and their credentials, `{"<id>": {"accessKeyId", "secretAccessKey"}}`. Both are optional for the service; the installer delivers an empty list and `{}`. HTTPS only; without `ca`, Mozilla's public roots are trusted. `suite.sh files-external-storage FILE` writes both ([INSTALL.md](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/INSTALL.md), section 8).

Without the first two inputs Files does not start, and an invalid external destination stops it too. Readiness requires both the database and the primary storage bucket; an unreachable external destination affects only its folders. Browsers never receive storage credentials.

## Not yet implemented

- Cross-application capabilities (Increment 3; [proposed contracts](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/prds/Done/files-capabilities.md)).
- External storage from member-added credentials, consumer cloud drives and WebDAV mounts (deferred by the owner decision of 2026-12-15; PRD 0048 increment 2 covers operator-approved S3-compatible destinations).
- Local filesystem storage: this needs a provisioned writable storage location, a deployment contract not yet defined.
