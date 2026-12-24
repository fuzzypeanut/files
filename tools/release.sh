#!/usr/bin/env bash
# Release logic, shared by the real release (.github/workflows/release.yml, a v* tag) and its CI dry-run, so both
# run the same steps. Formats and trust follow the platform: PRD 0040 (a two-platform OCI index by digest with SBOM
# and provenance attestations, notice and Trivy referrers) and PRD 0031 (a signed source index that operators add as
# a source). Everything runs in pinned containers; the host needs Docker with buildx, bash and git.
# Adapted from the Rust plugin template (fuzzypeanut/plugin-template-rust): the backend image is the root Dockerfile,
# the frontend module Web.Dockerfile, and package.py (also run by the platform's installer) signs the manifest.
#
#   image ARCH OUT
#       Build the backend image for linux/ARCH as an OCI archive with BuildKit SBOM and provenance, its license
#       notice bundle and a Trivy report (fails on HIGH or CRITICAL, except tools/trivy-exceptions.txt):
#       OUT/ARCH.oci.tar, .notices.tar, .vulnerabilities.json and .main.js. The AMD64 job also generates
#       OUT/frontend/ for the shared browser bundle. Run once per architecture, natively.
#   stage ARTIFACTS VERSION SERIAL OUT
#       From the selected architectures' outputs in ARTIFACTS: merge one image index tagged VERSION, push it by digest with
#       its referrers, compare the frontend builds, sign the package (package.py), verify it, and write the signed
#       source tree OUT/site (tools/release.py source) and the package files OUT/package.
#   resign PREVIOUS SERIAL OUT
#       Re-sign the source tree in PREVIOUS with a new serial and expiry; OUT/site is the new tree.
#   mirror OUT
#       Copy the pushed image (all included architectures) from the registry into OUT/site, making it a complete offline
#       copy that a local directory source serves without registry access.
#   dry-run ARTIFACTS N OUT
#       CI only: stage releases VERSION-dev.N and VERSION-dev.N+1 with test-only keys made here and a throwaway local
#       registry, check the published-version and re-signing rules, mirror the result and write OUT/install.json,
#       the values an operator confirms, for tests/install.sh. No key leaves this command.
#   source-url
#       Print where the source tree is served: FP_SOURCE_URL, else this GitHub repository's Pages address.
#
# stage reads FP_RELEASE_KEYS, a private directory holding publisher.key and index.key (Ed25519, PKCS#8 PEM), which
# the caller creates and removes; resign needs only index.key. Optional: FP_PUSH_REPOSITORY (default: the published
# repository below), FP_PLAIN_HTTP=1 for a plain-HTTP registry, FP_PREVIOUS_SOURCE (the published tree,
# tools/release.py fetch), FP_PUBLISHER_KEY_ID (default org.fuzzypeanut.release-1, the platform's PRD 0040 release
# key ID), FP_SOURCE_DAYS (index validity, default 30) and FP_SOURCE_HOSTS (extra HTTPS hosts for registry
# redirects, space-separated).
set -euo pipefail
umask 022
cd "$(dirname "${BASH_SOURCE[0]}")/.."
repo=$PWD
# The published image, its license and the version the dry run releases as VERSION-dev.N (a tag sets a real release's).
published=ghcr.io/fuzzypeanut/files
license=Apache-2.0
base=1.0.0
key_id=${FP_PUBLISHER_KEY_ID:-org.fuzzypeanut.release-1}
python=python@sha256:168d3a5d10f2152f8e8d77b6843ac82c22a846cfefeef7afdf9aa630404e82a7
# ORAS 1.4.0, Distribution registry 3 and Trivy, the digests the platform's release workflow uses.
oras_image=ghcr.io/oras-project/oras@sha256:5fabb4e523de1781443c227fca62782a51aeacd044413c07f54dc64935d7f013
registry_image=registry@sha256:478f5cb50b0be69cec368703677c25cfc92f69b47dc35ad0d79f797f461f00d2
trivy_image=${FP_TRIVY_IMAGE:-aquasec/trivy@sha256:6c905f47039ccead7e05e9c452b9a880e02d5a410d7eb6b70fa71fd9f7f54a36}
notices_type=application/vnd.fuzzypeanut.notices.v1+tar
trivy_type=application/vnd.fuzzypeanut.trivy.v1+json
mounts=(-v "$repo:$repo:ro")
# Adds PATH (at the same path, MODE ro or read-write) to the containers' mounts once; Docker refuses a repeated one.
volume() {
    local existing
    for existing in "${mounts[@]}"; do [[ "$existing" != "$1:$1"* ]] || return 0; done
    mounts+=(-v "$1:$1${2:+:$2}")
}

say() { printf '==> %s\n' "$*"; }
fail() { printf 'Error: %s\n' "$*" >&2; exit 1; }
py() { docker run --rm --network none --user "$(id -u):$(id -g)" "${mounts[@]}" -w "$PWD" "$python" python -B "$@"; }
field() { py -c 'import json, sys; value = json.load(open(sys.argv[1]))
for key in sys.argv[2:]: value = value[int(key)] if isinstance(value, list) else value[key]
print(value)' "$@"; }
# ORAS reads registry credentials from the Docker client configuration (docker login), read-only.
oras() {
    local config=${DOCKER_CONFIG:-$HOME/.docker}
    mkdir -p "$config"
    docker run --rm --network host --user "$(id -u):$(id -g)" -e HOME=/oras -v "$config:/oras/.docker:ro" \
        "${mounts[@]}" -w "$PWD" "$oras_image" "$@"
}
plain() { [[ "${FP_PLAIN_HTTP:-0}" != 1 ]] || printf '%s\n' "$1"; }

# Every Trivy exception needs an exp: date that has not passed (Trivy stops ignoring it on that date).
exceptions() {
    local line expiry
    while read -r line; do
        [[ -n "$line" && "$line" != \#* ]] || continue
        expiry=$(grep -oE 'exp:[0-9]{4}-[0-9]{2}-[0-9]{2}' <<<"$line") ||
            fail "tools/trivy-exceptions.txt: no exp: date in '$line'"
        [[ "${expiry#exp:}" > "$(date -u +%F)" ]] || fail "tools/trivy-exceptions.txt: '$line' has expired"
    done <tools/trivy-exceptions.txt
}

# The browser module is shared across architectures. Build it natively on each selected runner,
# and collect its notices once. For two architectures, stage compares the bytes before publication.
frontend() {
    local root=$work/browser
    docker buildx build --builder "$builder" --platform "linux/$arch" --file "$source/Web.Dockerfile" \
        --output "type=local,dest=$work/web" "$source"
    cp "$work/web/dist/main.js" "$out/$arch.main.js"
    [[ "$arch" == amd64 ]] || return 0

    # Give the pinned Vite collector only the frontend and the design system used by Web.Dockerfile.
    mkdir -p "$root/components/files"
    cp "$source/LICENSE" "$source/NOTICE" "$root/"
    cp -R "$source"/{web,package.json,package-lock.json,tsconfig.json} "$root/components/files/"
    git -C "$work/platform" checkout -q "$platform" -- components/design-system/src
    cp -R "$work/platform/components/design-system" "$root/components/"
    cp "$source/tools/notice-build.mjs" "$root/components/files/"
    cp "$out/$arch.main.js" "$root/components/files/expected.js"
    bash "$distribution/notices.sh" "$root" files "$arch" "$out/frontend" notice-build.mjs
    docker run --rm --network none --cap-drop ALL --security-opt no-new-privileges \
        -v "$out/frontend:/bundle:ro" "$trivy_image" sbom --offline-scan --skip-db-update --skip-version-check \
        --format spdx-json /bundle/components.cdx.json >"$out/frontend/components.spdx.json"
}

image() {
    [[ $# == 2 && ( "$1" == amd64 || "$1" == arm64 ) ]] || fail 'Usage: release.sh image amd64|arm64 OUT'
    exceptions
    local arch=$1 out revision layout platform source distribution
    mkdir -p "$2"
    out=$(realpath "$2")
    revision=$(git rev-parse HEAD)
    export SOURCE_DATE_EPOCH
    SOURCE_DATE_EPOCH=$(git log -1 --format=%ct HEAD)
    say "Building linux/$arch from $revision"
    # Use one export of the Files commit for both cargo-about and BuildKit. Only the
    # distribution tools come from the platform, at the same pin as the Rust SDK.
    work=$(mktemp -d)
    trap 'rm -rf -- "$work"' EXIT
    source=$work/source/components/files
    mkdir -p "$source"
    git archive "$revision" | tar -xf - -C "$source"
    volume "$work" ro
    platform=$(field "$source/compat/suite.json" platform commit)
    [[ "$platform" =~ ^[0-9a-f]{40}$ ]] || fail 'Invalid platform commit'
    git init -q "$work/platform"
    git -C "$work/platform" remote add origin https://github.com/fuzzypeanut/fuzzypeanut
    git -C "$work/platform" fetch -q --depth=1 --filter=blob:none origin "$platform"
    git -C "$work/platform" checkout -q "$platform" -- tools/distribution/{notices.sh,notices,describe_image.py}
    distribution=$work/platform/tools/distribution
    cp "$source/LICENSE" "$source/NOTICE" "$work/source/"
    bash "$distribution/notices.sh" "$work/source" files "$arch" "$work/notices"
    cp "$source/THIRD_PARTY_LICENSES.md" "$work/notices/"
    cp "$source/Dockerfile" "$work/Dockerfile"
    printf '\nCOPY --from=fp-notices / /usr/share/licenses/fuzzypeanut/files/\n' >>"$work/Dockerfile"
    tar --sort=name --owner=0 --group=0 --numeric-owner --mtime="@$SOURCE_DATE_EPOCH" -cf "$out/$arch.notices.tar" \
        -C "$work/notices" .
    builder=fp-release-$$
    docker buildx create --name "$builder" --driver docker-container >/dev/null
    trap 'docker buildx rm "$builder" >/dev/null 2>&1 || true; rm -rf -- "$work"' EXIT
    docker buildx build --builder "$builder" --platform "linux/$arch" --provenance=mode=max --sbom=true \
        --tag "$published:git-$revision" \
        --label "org.opencontainers.image.revision=$revision" \
        --label "org.opencontainers.image.licenses=$license" \
        ${GITHUB_REPOSITORY:+--label "org.opencontainers.image.source=${GITHUB_SERVER_URL:-https://github.com}/$GITHUB_REPOSITORY"} \
        --build-context "fp-notices=$work/notices" --file "$work/Dockerfile" \
        --output "type=oci,dest=$out/$arch.oci.tar,rewrite-timestamp=true" "$source"
    # Verify the revision, attestations and target notice inventory against the actual image.
    volume "$out" ro
    py "$distribution/describe_image.py" "$out/$arch.oci.tar" "$arch" "$revision"
    say "Scanning linux/$arch (HIGH and CRITICAL fail the release, except tools/trivy-exceptions.txt)"
    layout=$(mktemp -d)
    tar -xf "$out/$arch.oci.tar" -C "$layout"
    chmod -R a+rX "$layout"
    local status=0
    docker run --rm --cap-drop ALL --security-opt no-new-privileges -v "$layout:/image:ro" \
        -v "$repo/tools/trivy-exceptions.txt:/trivy-exceptions.txt:ro" "$trivy_image" \
        image --no-progress --input /image --scanners vuln --severity HIGH,CRITICAL --exit-code 1 --format json \
        --list-all-pkgs --ignorefile /trivy-exceptions.txt --show-suppressed >"$out/$arch.vulnerabilities.json" || status=$?
    rm -rf "$layout"
    # The findings, suppressed ones included, readable in the log.
    docker run --rm --cap-drop ALL --security-opt no-new-privileges --network none -v "$out:/out:ro" "$trivy_image" \
        convert --scanners vuln --format table --show-suppressed "/out/$arch.vulnerabilities.json" || ((status))
    ((status == 0)) || fail "Trivy found HIGH or CRITICAL vulnerabilities in linux/$arch"
    # The scratch image holds only the binary: Trivy must read its embedded dependency list (cargo auditable).
    local crates
    crates=$(py -c 'import json, sys
print(sum(len(r.get("Packages") or []) for r in json.load(open(sys.argv[1])).get("Results") or [] if r.get("Type") == "rustbinary"))' \
        "$out/$arch.vulnerabilities.json")
    ((crates > 0)) || fail "Trivy found no Rust dependencies in linux/$arch (build the binary with cargo auditable)"
    say "Trivy scanned $crates Rust packages in linux/$arch"
    frontend
    say "Built $out/$arch.oci.tar and $out/$arch.main.js"
}

# Every tag is checked before it is pushed: absent, or already this release's digest (a rerun pushes nothing).
absent() {
    local descriptor error
    # shellcheck disable=SC2046
    if descriptor=$(oras manifest fetch $(plain --plain-http) --descriptor "$1" 2>"$out/guard.err"); then
        [[ "$(grep -oE 'sha256:[0-9a-f]{64}' <<<"$descriptor" | head -1)" == "$2" ]] || fail "$1 already exists with another digest"
        return 1
    fi
    error=$(cat "$out/guard.err")
    [[ "$error" =~ (not\ found|NOT_FOUND|NAME_UNKNOWN|MANIFEST_UNKNOWN|DENIED|denied) ]] || fail "$1: $error"
}

# The private key directory, which must hold each named key.
keys() {
    keys=$(realpath "${FP_RELEASE_KEYS:?Set FP_RELEASE_KEYS to the private key directory}")
    local name
    for name in "$@"; do [[ -f "$keys/$name" ]] || fail "FP_RELEASE_KEYS has no $name"; done
    volume "$keys" ro
}

# Searches the outputs for the private keys themselves.
no_key_material() {
    ! grep -rlF -f <(cat "$keys"/*.key | grep -hE '^[A-Za-z0-9+/=]{16,}$') "$@" ||
        fail 'Key material found in the release output'
}

# The values an operator confirms when adding the source and trusting the publisher (README, "Installing").
operator_values() {
    py -c 'import hashlib, json, subprocess, sys
from base64 import urlsafe_b64encode
def raw(key): return subprocess.run(["openssl", "pkey", "-in", key, "-pubout", "-outform", "DER"], check=True, capture_output=True).stdout[-32:]
manifest = json.load(open(sys.argv[1] + "/manifest.json"))
publisher, index = raw(sys.argv[2]), raw(sys.argv[3])
print(json.dumps({"pluginId": manifest["id"], "name": manifest["name"], "version": manifest["version"],
    "frontend": "frontend" in manifest, "publisher": manifest["publisher"], "namespace": manifest["publisher"],
    "keyId": manifest["integrity"]["keyId"], "publisherKey": urlsafe_b64encode(publisher).decode().rstrip("="),
    "publisherFingerprint": hashlib.sha256(publisher).hexdigest(), "indexFingerprint": hashlib.sha256(index).hexdigest()}, indent=2))' \
        "$out/package" "$keys/publisher.key" "$keys/index.key"
}

# A missing artifact never changes which native platforms are required.
scope=()
case "${FP_RELEASE_ARCHITECTURES-amd64,arm64}" in
    amd64,arm64) architectures=(amd64 arm64) ;;
    amd64) architectures=(amd64); scope=(--amd64-only) ;;
    *) fail 'FP_RELEASE_ARCHITECTURES must be amd64 or amd64,arm64.' ;;
esac

stage() {
    [[ $# == 4 && "$3" =~ ^[1-9][0-9]*$ ]] || fail 'Usage: release.sh stage ARTIFACTS VERSION SERIAL OUT'
    local artifacts version=$2 serial=$3 push digest arch work previous=() hosts=() host
    if (( ${#architectures[@]} == 1 )) && [[ ! "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+-(dev|ci)\.[0-9]+(\.ci\.[0-9]+)?$ ]]; then
        fail 'Single-architecture staging is limited to development and CI versions.'
    fi
    artifacts=$(realpath "$1")
    mkdir -p "$4"
    out=$(realpath "$4")
    [[ ! -e "$out/site" ]] || fail "$out already holds a release"
    volume "$artifacts" ro; volume "$out"
    keys publisher.key index.key
    push=${FP_PUSH_REPOSITORY:-$published}
    local -a archives=()
    for arch in "${architectures[@]}"; do
        archives+=("$artifacts/$arch.oci.tar")
        for file in oci.tar notices.tar vulnerabilities.json main.js; do
            [[ -s "$artifacts/$arch.$file" ]] || fail "Missing $arch.$file in $artifacts"
        done
    done

    if (( ${#architectures[@]} > 1 )); then
        cmp "$artifacts/amd64.main.js" "$artifacts/arm64.main.js" || fail 'The frontend builds differ'
    fi
    py -c 'from tools.release import verify_frontend; import sys; verify_frontend(sys.argv[1])' "$artifacts/frontend"
    say "Building the image index for ${architectures[*]} ($version)"
    digest=$(py tools/release.py "${scope[@]}" merge "${archives[@]}" "$out/layout" "$version")
    printf '%s %s\n' "$push" "$digest" >"$out/image.txt"
    say "Pushing $push:$version ($digest) with its notice and Trivy referrers"
    if absent "$push:$version" "$digest"; then
        # shellcheck disable=SC2046
        oras cp --from-oci-layout "$out/layout:$version" $(plain --to-plain-http) "$push:$version" >/dev/null
    fi
    # Only the referrers the image does not have yet, so a rerun or a second tag of the same image adds none.
    local type file
    # shellcheck disable=SC2046
    oras discover $(plain --plain-http) --format json "$push@$digest" >"$out/referrers.json"
    while read -r type arch; do
        case $type in
            "$notices_type") file=$arch.notices.tar:application/x-tar ;;
            "$trivy_type") file=$arch.vulnerabilities.json:application/json ;;
            *) fail "Unknown referrer type $type" ;;
        esac
        # shellcheck disable=SC2046
        (cd "$artifacts" && oras attach $(plain --plain-http) --artifact-type "$type" \
            --annotation "org.fuzzypeanut.platform=linux/$arch" "$push@$digest" "$file" >/dev/null)
    done < <(py tools/release.py "${scope[@]}" referrers --missing "$out/referrers.json")
    # shellcheck disable=SC2046
    oras discover $(plain --plain-http) --format json "$push@$digest" >"$out/referrers.json"
    py tools/release.py "${scope[@]}" referrers "$out/referrers.json"

    # package.py signs the manifest as the platform's installer runs it: ROOT holds ca/, operator/ and packages/ (the
    # staged blobs, which must include the image index), with the publisher trust it checks the key against.
    say "Signing and verifying the package"
    work=$out/package-work
    rm -rf "$work"
    mkdir -p "$work/ca" "$work/operator" "$work/packages"
    cp "$out/layout/blobs/sha256/${digest#sha256:}" "$work/packages/"
    py -c 'import base64, json, subprocess, sys
raw = subprocess.run(["openssl", "pkey", "-in", sys.argv[1], "-pubout", "-outform", "DER"], check=True, capture_output=True).stdout[-32:]
print(json.dumps({sys.argv[2]: {"publisher": "org.fuzzypeanut", "namespace": "org.fuzzypeanut", "status": "active",
    "public_key": base64.urlsafe_b64encode(raw).decode().rstrip("=")}}))' "$keys/publisher.key" "$key_id" >"$work/trust.json"
    docker run --rm --network none --user "$(id -u):$(id -g)" "${mounts[@]}" -w "$PWD" -e "FP_PUBLISHER_KEY=$keys/publisher.key" \
        -e "FP_PUBLISHER_KEY_ID=$key_id" "$python" \
        python -B package.py "$work" "$published@$digest" "$artifacts/amd64.main.js" "$work/trust.json" "$version" "$artifacts/frontend"
    py tools/release.py package --manifest "$work/operator/files-manifest.json" --blobs "$work/packages" --out "$out/package"
    rm -rf "$work"
    docker run --rm --network none --user "$(id -u):$(id -g)" -v "$keys:$keys:ro" -v "$out:$out" "$python" \
        openssl pkey -in "$keys/publisher.key" -pubout -out "$out/publisher.pem"
    py tools/release.py verify --package "$out/package" --public-key "$out/publisher.pem"

    say "Writing the signed source tree (serial $serial)"
    if [[ -n "${FP_PREVIOUS_SOURCE:-}" ]]; then
        local before
        before=$(realpath "$FP_PREVIOUS_SOURCE")
        volume "$before" ro
        previous=(--previous "$before")
    fi
    for host in ${FP_SOURCE_HOSTS:-}; do hosts+=(--host "$host"); done
    py tools/release.py "${scope[@]}" source --site "$out/site" --package "$out/package" --layout "$out/layout" --serial "$serial" \
        --index-key "$keys/index.key" --days "${FP_SOURCE_DAYS:-30}" --name "$(basename "$published")" \
        "${previous[@]}" "${hosts[@]}"
    operator_values >"$out/operator.json"
    cp THIRD_PARTY_LICENSES.md "$out/package/"
    no_key_material "$out" "$artifacts"
    say "Staged $(field "$out/operator.json" pluginId) $version: $push@$digest"
}

resign() {
    [[ $# == 3 && "$2" =~ ^[1-9][0-9]*$ ]] || fail 'Usage: release.sh resign PREVIOUS SERIAL OUT'
    local previous
    previous=$(realpath "$1")
    mkdir -p "$3"
    out=$(realpath "$3")
    volume "$previous" ro; volume "$out"
    keys index.key
    py tools/release.py resign --site "$out/site" --previous "$previous" --serial "$2" --index-key "$keys/index.key" \
        --days "${FP_SOURCE_DAYS:-30}"
    no_key_material "$out"
}

mirror() {
    [[ $# == 1 ]] || fail 'Usage: release.sh mirror OUT'
    local push digest
    out=$(realpath "$1")
    volume "$out"
    read -r push digest <"$out/image.txt"
    rm -rf "$out/mirror"
    # shellcheck disable=SC2046
    oras cp $(plain --from-plain-http) "$push@$digest" --to-oci-layout "$out/mirror" >/dev/null
    cp -n "$out"/mirror/blobs/sha256/* "$out/site/blobs/sha256/"
    rm -rf "$out/mirror"
    say "Mirrored $push@$digest into $out/site"
}

dry_run() {
    [[ $# == 3 && "$2" =~ ^[1-9][0-9]*$ ]] || fail 'Usage: release.sh dry-run ARTIFACTS N OUT'
    local artifacts=$1 n=$2 work registry port status
    mkdir -p "$3"
    out=$(realpath "$3")
    work=$(mktemp -d)
    registry=fp-release-registry-$$
    # shellcheck disable=SC2064
    trap "docker rm -f '$registry' >/dev/null 2>&1 || true; rm -rf '$work'" EXIT
    say 'TEST ONLY: test keys made for this run and a throwaway local registry; nothing leaves this host'
    docker run -d --name "$registry" -p 127.0.0.1::5000 "$registry_image" >/dev/null
    port=$(docker port "$registry" 5000/tcp | head -1 | sed 's/.*://')
    # A legacy list-only referrer must be rejected before any image is pushed.
    mkdir "$work/incomplete"
    cp "$artifacts/amd64.oci.tar" "$work/incomplete/"
    tar -cf "$work/incomplete/amd64.notices.tar" LICENSE NOTICE THIRD_PARTY_LICENSES.md
    status=0
    local -a incomplete=("$work/incomplete/amd64.oci.tar")
    if (( ${#architectures[@]} > 1 )); then incomplete+=("$work/incomplete/arm64.oci.tar"); fi
    (volume "$work/incomplete"; py tools/release.py "${scope[@]}" merge "${incomplete[@]}" \
        "$work/incomplete/layout" test) >"$work/incomplete.log" 2>&1 || status=$?
    [[ $status != 0 ]] && grep -q 'amd64: notice referrer missing' "$work/incomplete.log" ||
        { cat "$work/incomplete.log"; fail 'Expected refusal of incomplete notices'; }
    say 'PASS an incomplete notice referrer is refused'
    install -d -m 700 "$work/keys"
    docker run --rm --network none --user "$(id -u):$(id -g)" -v "$work/keys:/keys" "$python" sh -ec '
        umask 077
        openssl genpkey -algorithm ED25519 -out /keys/publisher.key
        openssl genpkey -algorithm ED25519 -out /keys/index.key'
    export FP_RELEASE_KEYS=$work/keys FP_PLAIN_HTTP=1 FP_PUSH_REPOSITORY=localhost:$port/${published#*/}
    (stage "$artifacts" "$base-dev.$n" "$n" "$work/first")
    FP_PREVIOUS_SOURCE=$work/first/site stage "$artifacts" "$base-dev.$((n + 1))" "$((n + 1))" "$out"
    [[ "$(py -c 'import json, sys; print(" ".join(v["version"] for p in json.load(open(sys.argv[1]))["plugins"] for v in p["versions"]))' \
        "$out/site/index.json")" == "$base-dev.$n $base-dev.$((n + 1))" ]] || fail 'The second release did not carry the first forward'
    say 'PASS the second release lists both versions under a higher serial'
    status=0
    # A separate process, because errexit does not apply inside a subshell whose status is tested.
    (FP_PREVIOUS_SOURCE=$out/site bash tools/release.sh stage "$artifacts" "$base-dev.$((n + 1))" "$((n + 2))" "$work/again") \
        >"$work/again.log" 2>&1 || status=$?
    [[ $status != 0 ]] && grep -q 'is already published' "$work/again.log" || { cat "$work/again.log"; fail 'A published version was reused'; }
    say 'PASS a published version cannot be released again'
    status=0
    (bash tools/release.sh resign "$out/site" "$((n + 1))" "$work/stale") >"$work/stale.log" 2>&1 || status=$?
    [[ $status != 0 ]] && grep -q 'does not exceed' "$work/stale.log" || { cat "$work/stale.log"; fail 'A serial went back'; }
    (resign "$out/site" "$((n + 2))" "$work/resigned")
    # Alter only the published copy. Even a trailing newline must fail the signed asset digest.
    cp -R "$out/package" "$work/altered"
    printf '\n' >>"$work/altered/THIRD-PARTY-NOTICES.txt"
    volume "$work" ro
    status=0
    py tools/release.py verify --package "$work/altered" --public-key "$out/publisher.pem" >"$work/altered.log" 2>&1 || status=$?
    [[ $status != 0 ]] && grep -q '/THIRD-PARTY-NOTICES.txt is missing or does not match its digest' "$work/altered.log" ||
        { cat "$work/altered.log"; fail 'Expected refusal of altered frontend notices'; }
    say 'PASS altered frontend notice bytes are refused'
    py -c 'import json, sys
before, after = (json.load(open(path)) for path in sys.argv[1:])
assert after["plugins"] == before["plugins"] and after["source"]["serial"] == before["source"]["serial"] + 1' \
        "$out/site/index.json" "$work/resigned/site/index.json" || fail 'Re-signing changed the listed versions'
    say 'PASS re-signing needs a higher serial and keeps every version'
    mirror "$out"
    keys publisher.key index.key
    operator_values >"$out/install.json"
    no_key_material "$out"
    rm -rf "$work"
    say "Dry run complete: $out/site is a signed source with the image mirrored; $out/install.json holds the test-only public values"
}

case "${1:-}" in
    image | stage | resign | mirror) command=$1; shift; "$command" "$@" ;;
    dry-run) shift; dry_run "$@" ;;
    source-url)
        if [[ -n "${FP_SOURCE_URL:-}" ]]; then echo "$FP_SOURCE_URL"; else
            : "${GITHUB_REPOSITORY:?Set FP_SOURCE_URL}"
            echo "https://${GITHUB_REPOSITORY%%/*}.github.io/${GITHUB_REPOSITORY#*/}/" | tr '[:upper:]' '[:lower:]'
        fi ;;
    *) sed -n '2,/^set -euo pipefail$/p' "$0" | sed '$d' >&2; exit 2 ;;
esac
