# Contributing

1. Read [AGENTS.md](AGENTS.md). Its rules apply to every change.
2. Work on a branch and open a pull request against `main`.
3. Sign off every commit (`git commit -s`) to certify the
   [Developer Certificate of Origin](https://developercertificate.org/). The DCO check enforces it.
4. Include tests for behavior changes, and run `bash tests/compat.sh` before asking for review.
5. Do not commit secrets, keys or generated credentials.

## Branch protection for `main`

At the official beta (not before; owner decision 2026-12-17): require pull requests, require the `CI`, `DCO`,
`History` and pinned `Compatibility` checks to pass, block
force-pushes and deletions, and do not allow bypassing. An administrator applies exactly that with
`bash tools/protect-main.sh` (GitHub CLI).
