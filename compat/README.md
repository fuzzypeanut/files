# Platform compatibility

`suite.json` is the pinned suite manifest: the exact platform Files is qualified against, and the exact
releases of other components it is qualified together with (`components`, each
`{"id": ..., "repository": ..., "version": ..., "commit": ...}`). The Rust SDK pin in `Cargo.toml` and the
design-system pin in `Web.Dockerfile` name the same platform commit; move all three together, only in a pull
request whose CI passes.

`bash tests/compat.sh` fetches the pinned platform, builds Files with that platform's SDK and design system,
builds the platform's Authorization, and runs:

- `service`: the Rust unit tests; the signed manifest against the platform's manifest schema and its
  authoritative Office resources contract (`tests/manifest.sh`); and the service suite (`tests/run.sh`), the
  real Files and Authorization services over TLS against PostgreSQL provisioned the way the platform deploys
  it and a disposable S3-compatible server.
- `browser`: the built module in Chromium (the Shell's browser fixture) under the Shell's CSP against the
  real service (`FP_TEST_SUITE=ui tests/run.sh`).

CI runs both on every pull request and push on AMD64 and ARM64. `bash tests/compat.sh latest` does the same
against the newest platform (its latest release tag, or `main` until the platform publishes releases); CI runs
it weekly so a platform change that breaks Files is reported before a release depends on it.

Until the platform publishes signed releases (PRD 0040), Authorization and the deployment fixtures are built
from the platform source at the pinned commit. When releases exist, the suite manifest names released images
instead.

## Every compatibility bug becomes a regression test

When Files and the platform (or another component, such as Mail or an Office application) turn out to be
incompatible:

1. Add a test under `tests/compat/` that fails on the incompatible combination and passes on the fixed
   one, and name the issue it covers.
2. Add the counterpart test to every other repository involved, so each side keeps the pairing working on
   its own CI.
3. Fix the bug, and move `suite.json` to the combination that now passes.

Each `tests/compat/*.sh` runs from the repository root with `FP_PLATFORM_DIR` (the platform checkout),
`FP_PLATFORM_COMMIT`, `FP_COMPAT_MODE` (`pinned` or `latest`), `FP_TEST_FILES_IMAGE`,
`FP_TEST_AUTHORIZATION_IMAGE` and `FP_TEST_DIST` (the built module). It runs its tools in pinned containers
and exits non-zero on failure.
