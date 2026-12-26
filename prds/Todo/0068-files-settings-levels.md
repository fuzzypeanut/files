# PRD 0068 — Files: settings levels

Status: **In progress.** Applies [server, organization and personal settings (0066)](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/prds/Todo/0066-settings-levels.md) to Files. The [Files PRD](../Done/0013-files-native.md) holds the shared context.

## Current state

Files is the closest to the new model. It has a separately permissioned administration screen for quotas and external folders ([0047](../Done/0047-files-storage-and-administration.md), [0048](../Done/0048-files-interoperability.md)) and a personal screen for retention. The gap is between them: an administrator can't set a retention default or limit, and the screens don't say which level a value comes from.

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

## Requirements

| ID | Measurable acceptance criterion | Verification |
| --- | --- | --- |
| F-1 | Files declares the settings above and implements settings v1, including diagnosis. Its existing administration permission becomes the organization settings permission, and current grants keep working. | Shared contract fixtures; upgrade test |
| F-2 | Cleanup uses the effective retention values. | Service: member inside, above and below the limit |
| F-3 | Before saving a limit that would delete content sooner, the administrator sees how many members and items it affects and confirms. Nothing is deleted under the new limit for 7 days, and affected members are told. | Service with a test clock; browser |
| F-4 | Members see the server's and organization's limits beside their own retention choices, and which level set their quota. | Browser |
| F-5 | Diagnosis shows a member's quota, usage and retention with the level of each. It shows no file or folder names. | Service, including the raw response |
| F-6 | Existing personal retention values and member quotas are unchanged, and no limit applies until an administrator sets one. | Migration test |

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
