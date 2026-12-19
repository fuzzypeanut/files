---
name: release
description: Cut a signed release of Files by tagging a version, including first-time key and Pages setup, version rules, release notes and post-release checks. Use when the user asks to release, publish, tag or ship a version.
---

# Release

Releases are built and signed by `.github/workflows/release.yml` on GitHub-hosted runners, never on a laptop.
Every step is in `tools/release.sh`; pull requests run the same steps as a dry run and install the result on the
pinned platform. Pushing a tag publishes the image to GHCR, the source tree to GitHub Pages and a public GitHub
release, so confirm with the user before pushing the tag.

Nothing is published before the official beta (PRD 0052 D-3), and until PRD 0052 R-6 the platform still releases
Files from its own `components/files`. Do not push a release tag before the owner says so.

## First time only

1. Two Ed25519 keys, both git-ignored; never commit either. In a container, for example
   `docker run --rm -u "$(id -u)" -v "$PWD:/k" -w /k python@sha256:168d3a5d10f2152f8e8d77b6843ac82c22a846cfefeef7afdf9aa630404e82a7 openssl genpkey -algorithm ED25519 -out publisher.key`
   (signs packages), and the same for `index.key` (signs the source index).
2. Store them as the repository secrets `FP_PUBLISHER_KEY` and `FP_INDEX_KEY`
   (`gh secret set FP_PUBLISHER_KEY < publisher.key`), then move the private keys to offline storage the user
   controls. Never paste them into chat, issues or logs. If the publisher key is not the platform's
   `org.fuzzypeanut.release-1` key, set the repository variable `FP_PUBLISHER_KEY_ID` to its key ID.
3. Repository settings: Pages deploys from GitHub Actions (or set the variable `FP_SOURCE_URL` to another HTTPS
   address that will serve the workflow's Pages artifact).

## Each release

1. Choose the version (SemVer 2.0.0), continuing the platform's Files releases (`1.0.0-dev.N`, PRD 0040 D-B). A
   version can never be reused; the release refuses it.
2. Check that `package.py`'s `upgrade.from` covers the versions users may have installed, and its migration
   `targetRevision` names the newest file in `migrations/`.
3. Make sure `main` is green, including the Release workflow's `install` jobs, then tag the exact commit:
   `git tag -s vX.Y.Z -m "vX.Y.Z" && git push origin vX.Y.Z` (after the user confirms).
4. Watch the Release workflow (`gh run watch`). It publishes the image with its referrers, signs the package and
   the source (earlier versions stay listed), deploys Pages and creates the GitHub release with the operator
   values (`operator.json`) in its notes.
5. First release only: make the GHCR package public (GitHub → Packages → the image → settings) and set the
   repository variable `FP_RELEASE_ENABLED` to `true`, so the weekly run re-signs the index before it expires.
6. Edit the release notes: new permissions (operators must re-approve), migrations, operator inputs, upgrade
   strategy, known issues.

## If the release workflow fails

Fix the cause on `main`, then release a new version. Do not move or reuse a tag that has published artifacts.
Delete a tag only if nothing was published from it. Key rotation: README, "Rotating keys".
