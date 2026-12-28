# PRD 0068 — Files: settings levels

Status: **Done on 2026-12-28** in [Files #26](https://github.com/fuzzypeanut/files/pull/26). The [service and browser suites](https://github.com/fuzzypeanut/files/actions/runs/52167687139) and the [signed installation](https://github.com/fuzzypeanut/files/actions/runs/52167687130) passed on AMD64. Applies [server, organization and personal settings (0066)](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/prds/Todo/0066-settings-levels.md) to Files. The [Files PRD](0013-files-native.md) holds the shared context.

## Current state

Files connects server and organization limits to personal choices, quota writes and cleanup. The settings contracts it uses are on the platform's `main` and [pinned](#mainline-pin-2026-12-27).

## Settings

| Setting | Level | Rule |
| --- | --- | --- |
| Days before trash is deleted | Server, organization, personal | `limit` (minimum and maximum) |
| Versions to keep for each file | Server, organization, personal | `limit` (maximum) |
| Days to keep older versions | Server, organization, personal | `limit` (minimum and maximum). A minimum wins over the version count |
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

## Decisions, 2026-12-27

The owner confirmed these on 2026-12-27.

- **The minimum age wins over the version count.** When an
  administrator sets a minimum for "Days to keep older versions", a version
  beyond the count is deleted only once it is older than that minimum. A
  minimum that was lowered or removed keeps this effect for its seven-day
  grace period. Without a minimum the count works as before. Lowering or
  removing the minimum therefore needs the F-3 confirmation. It counts the
  versions released to the count, and every member of the scope with files or
  saved choices as affected.
- **More versions than the count allows.** Under a minimum age, Files can keep
  more versions than the count. They all use the member's quota.
- **External folders are exempt.** They belong to the
  organization and not to a member, so no inherited limit applies to them, this
  minimum included. Each keeps its own quota and the newest 25 versions of a
  file, with no age limit. Warnings don't count them.

| Criterion | Expected result | Verification |
| --- | --- | --- |
| F-2 and F-3 | A member who keeps one version under a 60-day minimum loses a version only after 60 days. With a server and an organization minimum, the stricter one applies, and removing it leaves the other. Warnings count exactly the versions released by a lower count or a removed minimum. An external folder keeps 25 versions and is in no warning. | `FP_TEST_SUITE=policy-floor bash tests/run.sh` |
| F-6 | A dev.10 worker cannot delete a younger version by count either. | Mixed suite, with a member who keeps one version |

## Known limitations

Any change to the affected versions or trash between the warning and the
confirmation returns `STALE_CONFIRMATION`, so an administrator of a busy
organization may need to review the warning more than once. This fails safely:
nothing is deleted.

After a rollback to a release without these settings, a cleanup pass of the old
worker stops at the first trash item or version that a minimum still covers but
the member's own choice would delete. The rest of that pass does not run,
including other expired items and the removal of deleted content from storage.
Each later pass stops in the same way until the minimum no longer covers the
item or the current release runs again. Nothing covered by the minimum is
deleted, but storage is not released in the meantime.

## Mainline pin, 2026-12-27

`compat/suite.json`, the SDK and the design system are pinned to platform
`main` at `86a06ec2c400fe5d27645208909320ab81c4a02c`. It contains the settings
work of platform #257, #258 and #261, which replaced the pull requests listed
in the handoff above. Two points follow the final contract.

- **Built-in defaults.** The effective and diagnostic answers report the
  operator's default quota with `valueSource: null` while no administrator has
  set or lowered it. They reported the server level before. The retention
  defaults already used null. The member's Files settings still say that the
  server sets this quota, because the operator configures it there.
- **Diagnostic tests.** Files declares none. Its diagnosis already shows every
  effective value and source, so there is no question left for a test to answer.

On AMD64, with this pin, 14 Rust unit tests and `bash tools/licenses.sh` (328
packages, inventory unchanged) passed. The suites passed with these PASS lines.

| Suite | PASS lines | Criteria |
| --- | --- | --- |
| Signed manifest | 6 | F-1 |
| Administration | 4 | F-1 |
| Service | 91 | F-1, F-2, F-6 |
| Policy | 23 | F-1 to F-6 |
| Policy races | 5 | F-2, F-3 |
| Policy floor | 7 | F-2, F-3 |
| Mixed versions | 3 | F-6 |
| Browser | 41 | F-3, F-4 |

The [signed installation](https://github.com/fuzzypeanut/files/actions/runs/52167687130)
on this pin passed at `5963b23`. It covers the live deletion review, the applied
settings and a member's choice at the organization maximum.

## Shared settings requirements (platform PRD 0066)

| Requirement | Files | Check |
| --- | --- | --- |
| S-9 | Files settings states that administrators with diagnostic access can view these settings. | Browser suite |
| S-10 | New requests use a changed limit within five seconds. The wait for the next scheduled cleanup pass, 30 seconds, is not included. | `FP_TEST_SUITE=policy-races`, which also times a cleanup pass that is already running |
| S-11 | One account keeps separate choices in two organizations, and an administrator of one is refused in the other. | Service and policy suites |
