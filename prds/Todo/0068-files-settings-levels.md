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
