# PRD 0068 — Files: settings levels

Status: **In progress.** Applies [server, organization and personal settings (0066)](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/prds/Todo/0066-settings-levels.md) to Files. The [Files PRD](../Done/0013-files-native.md) holds the shared context.

## Current state

Files connects server and organization limits to personal choices, quota writes and cleanup. The change waits for [platform changes](#platform-changes-needed-2026-12-27) that are not yet on the platform's `main`.

## Settings

| Setting | Level | Rule |
| --- | --- | --- |
| Days before trash is deleted | Server, organization, personal | `limit` (minimum and maximum) |
| Versions to keep for each file | Server, organization, personal | `limit` (maximum) |
| Days to keep older versions | Server, organization, personal | `limit` (minimum and maximum) |
| Default storage quota | Server, organization | `limit` (maximum) |
| Storage quota for one member | Organization | |
| External storage folders | Organization | |

The storage service, its own default quota and approved external destinations stay in the operator's configuration. The server quota starts from that default and can't exceed it. A member's own quota can't exceed the server's limit.

## Operator quota writes

| Criterion | Expected result | Verification |
| --- | --- | --- |
| F-1 and F-6 | Once a server maximum is active, the quota command refuses a larger override and preserves the existing value. A value at the cap and a return to the default both succeed. | Policy suite in tests/run.sh with the real Files command and PostgreSQL |

On 2026-12-26, `docker build -t fp-files-0068-operator-quota .` passed all 12 Rust tests.
With the platform checkout and Authorization image from `e167faf454cb7cd067da053d0a1af03f1e8eecba`,
the following command passed 23 policy checks.

```bash
FP_TEST_SUITE=policy FP_PLATFORM_DIR="$root" FP_TEST_FILES_IMAGE=fp-files-0068-operator-quota FP_TEST_AUTHORIZATION_IMAGE=fp-files-0068-operator-auth bash tests/run.sh
```

## Requirements

| ID | Measurable acceptance criterion | Verification |
| --- | --- | --- |
| F-1 | Files declares the settings above and implements settings v1, including diagnosis. Its existing administration permission becomes the organization settings permission, and current grants keep working. | Shared contract fixtures; upgrade test |
| F-2 | Cleanup uses the effective retention values. | Service: member inside, above and below the limit |
| F-3 | Before saving a limit that would delete content sooner, the administrator sees how many members and items it affects and confirms. Nothing is deleted under the new limit for 7 days, and affected members are told. | Service with a test clock; browser |
| F-4 | Members see the server's and organization's limits beside their own retention choices, and which level set their quota. | Browser |
| F-5 | Diagnosis shows a member's quota, usage and retention with the level of each. It shows no file or folder names. | Service, including the raw response |
| F-6 | Existing personal retention values and member quotas are unchanged, and no limit applies until an administrator sets one. | Migration test |

## Stored member quota under a server cap

| Criterion | Expected result | Verification |
| --- | --- | --- |
| F-4, F-6 and 0066 S-7 | An administrator sees the stored member quota and the smaller server limit separately. Saving an unchanged value cannot replace the original quota. | The managed UI fixture stores an override before applying a cap. Chromium checks both amounts, and the final service read verifies the original override. |

On 2026-12-26, `bash tests/compat.sh pinned browser` passed against platform
`e167faf454cb7cd067da053d0a1af03f1e8eecba`. Chromium and the final service read
verified a stored 4 GiB plus one byte under a 2 GiB cap.

## Out of scope

- Legal holds.
- Changing who a file is shared with, which is a permission and not a setting.

## Personal choices and effective values

| Criterion | Expected result | Verification |
| --- | --- | --- |
| F-4 and 0066 S-7 | Each effective retention value names its source, including a Files default and an administrator cap. A member can remove a saved choice while keeping other choices. | Chromium in tests/ui/browser.mjs and the signed organization cap in tests/install-browser.mjs |
| F-6 | Removing a version count sends only its null value. The persisted trash choice and its revision history survive. | tests/files.py checks the personal snapshot after the browser run |

On 2026-12-26, `docker build -f Web.Dockerfile -t fp-files-0068-retention-source-web .`
and `bash tests/compat.sh pinned browser` passed against platform `e167faf454cb7cd067da053d0a1af03f1e8eecba`.
The signed installer assertion still needs the release workflow.

## Integration of personal and administrator choices

| Criterion | Expected result | Verification |
| --- | --- | --- |
| F-4 | Saving exactly the inherited bound is a personal choice. Clearing that choice restores the source, even if the numeric value stays the same. | Both Chromium fixtures save seven days at a range endpoint and clear the choice. The installation test checks the organization maximum and the Gateway's effective response. |
| F-4, F-6 | A committed reset followed by an unsuccessful read cannot restore the old choice during an unrelated edit. | Chromium interrupts the personal snapshot read, verifies editing is disabled, reloads and checks the persisted empty snapshot. |

On 2026-12-26, the integrated module passed all six signed manifest checks
and all 41 browser suite checks. The backend matches `371643a`. The test
platform and its Authorization and browser images use the pinned
`e167faf454cb7cd067da053d0a1af03f1e8eecba` checkout. With that checkout in
`FP_PLATFORM_DIR`, the combined module extracted to `FP_TEST_DIST`, and the
three fixture image variables from `tests/compat.sh`, the checks were

```bash
docker build -f Web.Dockerfile -t fp-files-0068-combined-web .
bash tests/manifest.sh
FP_TEST_SUITE=ui bash tests/run.sh
```

The manifest check uses a temporary publisher key and a fixture image digest.
Full installation through the Registry still requires the disposable CI runner.

## Integrated service verification

On 2026-12-26 the integrated browser and manifest checks above were supplemented
by four runs against PostgreSQL and the pinned Authorization service.

| Criteria | Evidence |
| --- | --- |
| F-1 | The administration fixture checks existing permission grants, scope and withdrawal. The policy fixture checks authorization and replay. |
| F-2 | Policy and API tests exercise retention bounds, effective cleanup and stale candidates. The race fixture checks when the worker observes the winning revision. |
| F-3 | Policy tests cover confirmation, member notifications and the seven-day delay. The race fixture checks independent deadlines after successive tightenings. |
| F-4 | Chromium checks both limit sources, personal resets and quota attribution. |
| F-5 | Policy checks inspect the diagnosis response and verify refusal after grant withdrawal. |
| F-6 | The migration fixture stages existing retention and quota data before applying settings migrations. Policy tests exercise the operator command under a new cap. |

With the backend and Authorization fixture images and pinned platform above,
the following suites produced 4, 5, 23 and 91 PASS lines respectively.

```bash
for suite in administration policy-races policy api; do
  FP_TEST_SUITE="$suite" bash tests/run.sh || exit 1
done
```

## Integration handoff, 2026-12-26

The tested source at `16e56df` on `codex/0068-integration` contains Files
`main` at `bf5b64c` and the full draft chain #16 → #17 → #18 → #19 → #20 → #21
through `48e00cb`. The dependencies passed CI, Compatibility, History, DCO
and Release on their respective heads. [The signed installation on #21](https://github.com/fuzzypeanut/files/actions/runs/51656571904)
predates the final personal reset and quota changes. The combined follow-up
targets Files `main` after that chain. Files #22, a separate Office extension,
was outside that run. The combined line below includes it.

The development checkout `e167faf454cb7cd067da053d0a1af03f1e8eecba` differs
from platform `main`. The platform settings changes tracked in
[fuzzypeanut/fuzzypeanut](https://github.com/fuzzypeanut/fuzzypeanut/pulls)
#209, #211, #212, #226, #229, #230 and #232 were open at this check.
#231 had merged. Once mainline includes these contracts, update
`compat/suite.json`, `Cargo.toml`, `Cargo.lock` and `Web.Dockerfile` together.
Run `bash tests/compat.sh pinned all` and `bash tools/licenses.sh` and review
the generated inventory. The final PR needs fresh CI, DCO, History,
pinned service and browser results, and the Release image, dry-run and
install jobs. The pull request event runs the signed installation on
disposable AMD64 infrastructure. Check the `install-evidence-ubuntu-24.04`
artifact and the installer log for the live deletion warning, Gateway
diagnosis and the member saving and clearing seven days at the organization
cap. This verification uses test keys and requires no release tag.

The additional mixed-version verification passed on the controlled pin
with the local dev.10 fixture. The current backend build inputs are identical
to `371643a`. The old worker preserved one trash item, one prior revision
and two ready blobs on each of four protected sweeps. After the fixture
expired protection it left no trash item, no prior revision and one ready
blob. The pinned service CI rebuilds dev.10 from
`0239db606ced69afd68935dc3b5bd1fa9ccabae2`.

```bash
FP_PLATFORM_DIR="$root" FP_TEST_SUITE=mixed \
  FP_TEST_FILES_IMAGE=fp-files-0068-operator-quota \
  FP_TEST_PREVIOUS_IMAGE=fp-files-settings:dev10 \
  FP_TEST_AUTHORIZATION_IMAGE=fp-files-0068-operator-auth bash tests/run.sh
```

## Combined line, 2026-12-27

`finish/0068-settings-levels` joins the integration line at `171de1f` with the
Files editor point (platform PRD 0043) as package 1.0.0-dev.17. It contains
the commits of #16 to #21. `bash tests/compat.sh pinned all` passed on AMD64 at
`19328be` against the development platform `e167faf454cb7cd067da053d0a1af03f1e8eecba`
with 179 PASS lines. The run covered the administration, policy, race and
mixed-version suites. `bash tools/licenses.sh` left the inventory unchanged.

## Platform changes needed, 2026-12-27

Files was checked against platform `main` at `e91d343b6ea3337d8df1ebca218283502a590ea8`
with `bash tests/compat.sh latest service`. It builds, its unit tests pass and
the signed manifest is then refused. The policy suite run separately against the same
commit passes its first 11 checks and stops at the settings v1 contract. These
platform pull requests hold what is missing.

| Platform PR | What Files needs from it |
| --- | --- |
| [#207](https://github.com/fuzzypeanut/fuzzypeanut/pull/207) | Server and organization settings pages, and the base of the PRs below |
| [#209](https://github.com/fuzzypeanut/fuzzypeanut/pull/209) | `OrganizationSnapshot` and the `X-FP-Include-Inherited` header |
| [#211](https://github.com/fuzzypeanut/fuzzypeanut/pull/211), [#212](https://github.com/fuzzypeanut/fuzzypeanut/pull/212) | Diagnosis through the Gateway and in the Shell (F-5) |
| [#226](https://github.com/fuzzypeanut/fuzzypeanut/pull/226) | `DELETION_CONFIRMATION_REQUIRED` and `STALE_CONFIRMATION`, with their Shell review (F-3) |
| [#229](https://github.com/fuzzypeanut/fuzzypeanut/pull/229) | `readOnly` in the manifest schema, for storage used |
| [#230](https://github.com/fuzzypeanut/fuzzypeanut/pull/230) | `valueSource` and a null source for defaults (F-4) |
| [#232](https://github.com/fuzzypeanut/fuzzypeanut/pull/232) | `editor: "application"` in the manifest schema, for member quotas and external folders |

The organization settings binding (#231) and the editor provider API (#244)
are already on platform `main`.

A local platform commit, `bfa0dc3`, joins these changes with a recent `main`.
It isn't on GitHub, so it can't be the pin. With its contracts, Authorization and browser
fixture, and Files' SDK and design system still at `e167faf`, the manifest,
administration, policy, policy race and browser suites passed on AMD64 with 6,
4, 23, 5 and 41 PASS lines.

The PRD stays in Todo until the pin is a platform `main` commit with these
changes and the signed installation passes on that pin.
