#!/usr/bin/env bash
# Installs Files on a FuzzyPeanut platform the way an operator does (PRD 0031): the platform's own Compose installer at
# the commit pinned in compat/suite.json, then, in the Administrative Shell only, Files' signed source added by its
# index key fingerprint and its publisher key trusted for its namespace. The installer installs its own build of Files
# (until PRD 0052 R-6), and the Registry upgrades a plugin with a database only through recovery, so the
# administrator disables and uninstalls that Files with its data kept, then installs this release with one
# confirmation (fetch, verification, admission, provisioning, enrollment and activation by the platform), entering the
# installation's object-storage credential. It then checks that Files serves through the Gateway: its route stores a
# folder and a file in object storage and reads them back, and its module mounts in the workspace and lists the
# folder. Chromium drives the Shells. Adapted from the Rust plugin template.
#
#   bash tests/install.sh SOURCE
#
# SOURCE is the output of `tools/release.sh dry-run`: site/ (a signed source tree with the image mirrored) and
# install.json (the test-only values an operator confirms). CI ONLY: it installs a complete platform on this host
# (Compose project "fuzzypeanut", ports 8443 and 8444) and needs a disposable machine. It refuses to run unless
# CI=true. Optional: FP_BUILD_CACHE (BuildKit cache for the platform images, such as type=gha), FP_EVIDENCE.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
[[ "${CI:-}" == true ]] || { echo 'tests/install.sh installs a whole platform; it runs only in CI (CI=true).' >&2; exit 2; }
[[ $# == 1 && -s "$1/install.json" && -s "$1/site/index.json" ]] || { echo 'Usage: bash tests/install.sh SOURCE' >&2; exit 2; }
release=$(realpath "$1")
python=python@sha256:168d3a5d10f2152f8e8d77b6843ac82c22a846cfefeef7afdf9aa630404e82a7
suite() { sed -n "s/.*\"$1\": \"\([^\"]*\)\".*/\1/p" compat/suite.json | head -1; }
work=$(mktemp -d)
chmod 0755 "$work"
platform=$work/platform state=$work/state
export FP_HOME=$work/fuzzypeanut FP_CARGO_JOBS=4
evidence=${FP_EVIDENCE:-$work/evidence}
mkdir -p "$evidence" "$state"
step() { printf '\n== %s\n' "$*"; }

diagnostics() {
    [[ $? == 0 ]] && return
    bash "$platform/tools/installer/suite.sh" status || true
    for container in $(docker ps -aq --filter label=com.docker.compose.project=fuzzypeanut) \
                     $(docker ps -aq --filter label=fuzzypeanut.io/execution); do
        echo "== $(docker inspect --format '{{.Name}} {{.State.Status}}' "$container")"
        docker logs --tail 40 "$container" 2>&1 || true
    done
}
trap diagnostics EXIT

step "Platform $(suite commit)"
git init -q "$platform"
git -C "$platform" fetch -q --depth 1 "$(suite repository)" "$(suite commit)"
git -C "$platform" -c advice.detachedHead=false checkout -q FETCH_HEAD
# The installer signs locally built images by digest, which needs the containerd image store.
if ! docker info --format '{{json .DriverStatus}}' | grep -q io.containerd.snapshotter.v1; then
    if sudo test -f /etc/docker/daemon.json; then sudo cat /etc/docker/daemon.json; else echo '{}'; fi |
        docker run --rm -i --network none "$python" python -c 'import json, sys
config = json.load(sys.stdin); config.setdefault("features", {})["containerd-snapshotter"] = True; print(json.dumps(config))' \
        >"$work/daemon.json"
    sudo install -m 0644 "$work/daemon.json" /etc/docker/daemon.json
    sudo systemctl restart docker
fi
docker build -q -t fp-ci-browser:local -f "$platform/components/shell/tests/Dockerfile" "$platform/components/shell" >/dev/null

step 'Installing the platform with its own installer (Compose)'
started=$(date +%s)
# CI logs are public, and the installer ends with the first administrator's one-time enrollment invitation. The log gets
# the output without any line that is only such a 43-character token; the check fails if the invitation shows anyway.
bash "$platform/tools/installer/suite.sh" install 2>&1 | tee "$work/install.out" |
    sed -u -E '/^[[:space:]]*[A-Za-z0-9_-]{43}[[:space:]]*$/d' | tee "$work/install.log"
shown=0
grep -qF -f "$FP_HOME/runtime/credentials/enrollment-invitation" "$work/install.log" || shown=$?
[[ -s "$FP_HOME/runtime/credentials/enrollment-invitation" && $shown == 1 ]] ||
    { echo 'FAIL the log shows the enrollment invitation, or that could not be checked' >&2; exit 1; }
echo "PASS the platform installed in $(( $(date +%s) - started )) s"
# The installation's object-storage credential, which the operator gives Files (the installer's own Files receives it as
# an operator input; an administrator enters it when installing from a source). Only the storage service's user reads it.
docker run --rm --network none --user 999:999 -v "$FP_HOME/runtime/storage:/storage:ro" "$python" python -c 'import json
print(json.dumps({"accessKeyId": open("/storage/access").read().strip(), "secretAccessKey": open("/storage/secret").read().strip()}))' \
    >"$state/storage-credential.json"
chmod 0600 "$state/storage-credential.json"

step 'Publishing the plugin source as a local directory source'
# What an operator does with a downloaded or mirrored source tree: copy it under the installation's sources
# directory, readable by the fetcher (group 999). Everything else happens in the Shells.
name=$(docker run --rm --network none -v "$release/install.json:/install.json:ro" "$python" \
    python -c 'import json; print(json.load(open("/install.json"))["pluginId"].rsplit(".", 1)[1])')
docker run --rm --network none -v "$release/site:/site:ro" -v "$FP_HOME/runtime/sources:/sources" "$python" sh -ec '
    target=/sources/$1
    rm -rf "$target"
    install -d -o "$2" -g 999 -m 0750 "$target" "$target/blobs" "$target/blobs/sha256"
    for blob in /site/blobs/sha256/*; do install -o "$2" -g 999 -m 0440 "$blob" "$target/blobs/sha256/"; done
    install -o "$2" -g 999 -m 0640 /site/index.json "$target/index.json"' sh "$name" "$(id -u)"
docker run --rm --network none -v "$release/install.json:/install.json:ro" "$python" python -c 'import json, sys
values = json.load(open("/install.json")); values["source"] = sys.argv[1]; values["architecture"] = sys.argv[2]
print(json.dumps(values))' "$name" "$(docker version --format '{{.Server.Arch}}')" >"$state/install.json"
install -m 0600 "$FP_HOME/runtime/credentials/enrollment-invitation" "$state/enrollment-invitation"

# The controller can attach a workload network during any browser request.
# Use the pinned installer's isolated Chromium network for both phases.
browser_image=fp-ci-browser:local
# shellcheck source=/dev/null
source "$platform/tools/installer/tests/browser.sh"
browser() {
    browser_run \
        -e FP_APP_ORIGIN=https://fp-app.localhost:8443 -e FP_ADMIN_ORIGIN=https://fp-admin.localhost:8444 \
        -e FP_ORGANIZATION=household -v "$state:/state" -v "$evidence:/evidence" \
        -v "$1:/fixture-test/test.mjs:ro" -- /fixture-test/test.mjs "${@:2}"
}

step 'Enrolling the first administrator (the platform'"'"'s own browser test)'
browser "$platform/tools/installer/tests/suite-browser.mjs" enroll
step 'Adding the source, trusting the publisher, replacing the installer'"'"'s Files and installing this release in the Administrative Shell'
browser "$PWD/tests/install-browser.mjs"
printf '\nFiles installed from its signed source and serves through the Gateway.\n'
