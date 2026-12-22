# PRD 0013-3 — Files increment 3: native application integration

Status: **Done.** Increment 3 of the [Files PRD](0013-files-native.md), which holds the shared context. The contracts are final as [Files capabilities 1.0.0](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/prds/Done/files-capabilities.md) (commit `8f668ba`), and the Files provider and consumer, with Mail and the three Office providers, are integrated at `3abd5ae` ([verification](../../VERIFICATION.md#cross-application-capabilities-traceability) · [deployment](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/docs/evidence/native-interoperability-integration/README.md)). The owner's 2026-12-12 decision that the Office editors require Files reverses part of this direction; that work is [PRD 0043](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/prds/Todo/0043-office-editors-require-files.md).

## Increment 3 — Native application integration (contracts proposed before implementation)

The proposed contracts are in [files-capabilities.md](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/prds/Done/files-capabilities.md), awaiting coordinated review.

Unified discovery and navigation for Documents, Spreadsheets, Presentations, Mail attachments and ordinary files, without moving editable Office state into Files or reading another application's database. Minimal versioned capabilities will be proposed for coordinated review: authorized resource discovery, open, link, attachment transfer and export. Files remains fully usable when those applications are absent.
