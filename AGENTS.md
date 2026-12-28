# Files: agent and contributor instructions

Files is a FuzzyPeanut native application: a Rust service that owns its PostgreSQL metadata and stores file
content as verified chunk objects in operator-approved S3-compatible storage, and a Svelte 5 module mounted
by the Shell. The core platform (Identity, Authorization, Registry, Gateway, Shell, the SDKs and the design
system) lives in the [platform repository](https://github.com/fuzzypeanut/fuzzypeanut). Read the platform's
AGENTS.md, SPECIFICATION.md and docs/security.md before changing behavior. They bind this repository too.

- Never weaken a security property to make a test pass: Authorization checks on every request, per-chunk
  SHA-256 verification, organization-scoped storage namespaces, content-free append-only audit, no storage
  credentials in browsers, the Shell CSP.
- Public contracts and data ownership do not change in this repository without the matching platform
  change. No platform source is copied in: the SDK and design system are pinned to the platform commit in
  `compat/suite.json`, and `tests/compat.sh` fetches that platform for the tests.
- This repository is the sole authoritative implementation under PRD 0052. All application changes and application-specific tests land here only; the former internal platform copy is frozen pending removal (R-7). Platform integration consumes signed standalone artifacts through the plugin ecosystem. Do not mirror changes into the platform.
- PRDs for Files are in `prds/` ([index](prds/README.md)). PRDs for the platform or several applications, the shared numbering
  and the execution order are in the platform repository.
- Migrations are forward-only and run with the migration role; the runtime role cannot change the schema.
- Everything runs in pinned containers: `docker build .`, `docker build -f Web.Dockerfile .`,
  `bash tests/compat.sh`, `bash tools/licenses.sh`. Never claim a check passed that you did not run.
- Releases: `tools/release.sh` and `.github/workflows/release.yml` (README, "Releasing"). Pull requests
  run a dry run with test-only keys and install it on the pinned platform (`tests/install.sh`, CI only). This
  repository publishes nothing; the platform does (platform PRD 0095, R-1).
  Add a Trivy exception only with the owner's approval and an expiry.
  The binary is built with `cargo auditable` and embeds its dependency list, so Trivy scans its Rust crates.
- Every compatibility bug becomes a regression test under `tests/compat/`, and its counterpart in each
  other repository involved (`compat/README.md`).
- Sign off every commit (`git commit -s`). Apache-2.0; keep `THIRD_PARTY_LICENSES.md` current. Never commit
  secrets, keys, real deployment state or private addresses.
