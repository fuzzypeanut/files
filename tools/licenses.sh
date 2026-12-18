#!/usr/bin/env bash
# Regenerate THIRD_PARTY_LICENSES.md and enforce the license policy. Runs Cargo and Python in pinned containers.
# Downloads crate metadata from crates.io and the pinned platform SDK from GitHub; sends nothing else.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
rust=rust@sha256:391b75c3f92c9be38199a8c5b93a4e05394f1b33e288aac99f327706f918a578
python=python@sha256:168d3a5d10f2152f8e8d77b6843ac82c22a846cfefeef7afdf9aa630404e82a7
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work/cargo-home"
docker run --rm --user "$(id -u):$(id -g)" -e CARGO_HOME=/cargo -v "$work/cargo-home:/cargo" -v "$PWD:/src:ro" \
    -w /src "$rust" cargo metadata --locked --format-version 1 --filter-platform x86_64-unknown-linux-musl >"$work/cargo.json"
docker run --rm --network none --user "$(id -u):$(id -g)" -v "$PWD:/src" -v "$work:/work:ro" "$python" \
    python -B /src/tools/licenses.py /work/cargo.json
