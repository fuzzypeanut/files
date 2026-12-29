#!/usr/bin/env bash
# Signed Files qualification on an isolated Compose installation, and on Restricted K3s with
# FP_FILES_QUAL_K3S=1. Builds this Files checkout, the pinned platform and its pinned native provider,
# signs and stages the package, delivers Files' storage credential and egress profile through
# the deployment controller, and drives Chromium through the real Shell against a disposable self-hosted S3-compatible server over TLS.
# Synthetic identities and files only.
#
# Leaves persistent owner-dev, other projects and other containers untouched. Set FP_FILES_QUAL_KEEP=1
# to keep the disposable installation for inspection; remove it with `qualify.sh down STATE_DIR`.
set -euo pipefail
umask 077
cd "$(dirname "${BASH_SOURCE[0]}")/../.."
files=$PWD
here=$files/tests/signed
python_image=python@sha256:168d3a5d10f2152f8e8d77b6843ac82c22a846cfefeef7afdf9aa630404e82a7
postgres_image=postgres@sha256:64c8b0d31e4ab6ea665e8426ea406a94bf52de3c05b3a4a8bf713704eefa9328
export FP_QUAL_TAG=${FP_FILES_QUAL_TAG:-$(git rev-parse --short HEAD)}
export FP_QUAL_ARCH
FP_QUAL_ARCH=$(docker version --format '{{.Server.Arch}}')
case "$FP_QUAL_ARCH" in amd64|arm64) ;; *) echo "Unsupported architecture $FP_QUAL_ARCH" >&2; exit 1 ;; esac
export FP_DOCKER_GROUP
FP_DOCKER_GROUP=$(stat -c '%g' /var/run/docker.sock)
if [[ "${1:-}" == down ]]; then
    state=$(realpath "${2:?Supply the state directory}")
    [[ -O "$state" && -f "$state/.fp-files-qual" && ! -L "$state/.fp-files-qual" && -O "$state/.fp-files-qual" ]] || { echo "Not a Files qualification directory" >&2; exit 2; }
else
    if [[ -n ${FP_FILES_QUAL_STATE:-} ]]; then
        mkdir -m 0700 -- "$FP_FILES_QUAL_STATE"
        state=$(realpath "$FP_FILES_QUAL_STATE")
    else
        state=$(mktemp -d /tmp/fp-files-qual.XXXXXXXX)
    fi
    # Bind teardown to this private state directory and its own Docker project.
    sha256sum <<<"$state" | cut -c1-16 >"$state/.fp-files-qual"
    mkdir "$state/platform"
fi
fixture=$(sha256sum <<<"$state" | cut -c1-16)
[[ $(<"$state/.fp-files-qual") == "$fixture" ]] || { echo "Files qualification state mismatch" >&2; exit 2; }
project="fp-files-qual-$fixture"
export FP_SECRETS_DIR="$state/secrets"
evidence=${FP_FILES_QUAL_EVIDENCE:-$state/evidence}
export FP_CONNECTED_ID=${FP_CONNECTED_ID:-$(printf '%064d' 0)}
storage_volume="$project-storage"
dc() { docker compose -p "$project" -f components/deploy/compose.yaml -f components/deploy/owner-dev.compose.yaml -f "$here/compose.yaml" "$@"; }
operator() {
    local service=$1 database=$2
    shift 2
    dc run --no-deps --rm -T -v "$FP_SECRETS_DIR/operator:/bootstrap:ro" -e "FP_DATABASE_URL_FILE=/bootstrap/$database-url" "$service" "$@"
}
configure() {
    docker run --rm --network none -v "$FP_SECRETS_DIR:/owner" -v "$here:/signed:ro" "$python_image" python -B /signed/configure.py "$@"
}
step() { printf '\n== %s\n' "$*"; }
pass() { printf 'PASS %s\n' "$*" | tee -a "$evidence/qualification.txt"; }
teardown() {
    docker rm -fv "$project-k3s" >/dev/null 2>&1 || true
    docker network rm "$project-k3s" >/dev/null 2>&1 || true
    # Remove only workloads the controller created on this project's connected network.
    for container in $(docker ps -aq --filter "label=fuzzypeanut.io/execution" --filter "network=${project}_connected"); do
        docker rm -f "$container" >/dev/null
    done
    docker network rm "${project}_externalnet" >/dev/null 2>&1 || true
    if [[ -f components/deploy/compose.yaml ]]; then dc down --volumes --remove-orphans >/dev/null; fi
    cd "$files"
    docker volume rm "$storage_volume" >/dev/null 2>&1 || true
    docker run --rm --network none -v "$state:/fixture" --entrypoint sh "$postgres_image" -ec 'find /fixture -mindepth 1 -delete'
    rmdir "$state"
}
cd "$state/platform"
if [[ "${1:-}" == down ]]; then teardown; exit 0; fi
if [[ "${FP_FILES_QUAL_KEEP:-0}" != 1 ]]; then trap teardown EXIT; else echo "State: $state"; fi
mkdir -p "$evidence"

step "Build platform and Files images ($FP_QUAL_TAG)"
# Unpack only the platform services and their contracts. Application and provider
# trees must be absent even when an older platform commit still contains them.
# The public configuration files are mounted into services running as uid 999.
# Relax the umask only for extracting these tracked files, never for fixture keys.
repository=$(jq -er .platform.repository "$files/compat/suite.json")
commit=$(jq -er .platform.commit "$files/compat/suite.json")
[[ "$repository" == https://* && "$commit" =~ ^[0-9a-f]{40}$ ]]
git init -q --bare "$state/source"
git -C "$state/source" -c transfer.fsckObjects=true fetch -q --depth 1 "$repository" "$commit"
[[ $(git -C "$state/source" rev-parse FETCH_HEAD) == "$commit" ]]
git -C "$state/source" archive "$commit" .dockerignore contracts compat/suite.json tools/installer/components.sh tools/installer/tests/browser.sh \
    components/{deploy,identity,authorization,audit,gateway,deployment-controller,registry,shell,design-system,sdk-rust,sdk-typescript,sdk-python} | (umask 022; tar -xf -)
source tools/installer/components.sh
unset FP_COMPONENT_DIR_FP_AUTH
export XDG_CACHE_HOME="$state/cache"
provider=$(component_source fp-auth)
echo "Platform $commit, fp-auth $(component_pin fp-auth commit)"
docker build -q -t "fp-files-qual-fp-auth:$FP_QUAL_TAG" "$provider" >/dev/null
for component in identity authorization audit gateway deployment-controller; do
    docker build -q -t "fp-files-qual-$component:$FP_QUAL_TAG" "components/$component" >/dev/null
done
docker build -q -f components/registry/Dockerfile -t "fp-files-qual-registry:$FP_QUAL_TAG" . >/dev/null
docker build --progress=plain --build-arg "FP_GATEWAY_IMAGE=fp-files-qual-gateway:$FP_QUAL_TAG" -f components/shell/Dockerfile \
    -t "fp-files-qual-shell:$FP_QUAL_TAG" . >/dev/null
browser_image=${FP_TEST_BROWSER_IMAGE:-fp-files-qual-browser:$FP_QUAL_TAG}
if [[ -z ${FP_TEST_BROWSER_IMAGE:-} ]]; then
    docker build -q -f components/shell/tests/Dockerfile -t "$browser_image" components/shell >/dev/null
fi
docker build -q -t "fp-files-qual-files:$FP_QUAL_TAG" "$files" >/dev/null
docker build -q -f "$files/Web.Dockerfile" -t "fp-files-qual-files-web:$FP_QUAL_TAG" "$files" >/dev/null
arch=$(docker image inspect "fp-files-qual-files:$FP_QUAL_TAG" --format '{{.Architecture}}')
[[ "$arch" == "$FP_QUAL_ARCH" ]] || { echo "Expected $FP_QUAL_ARCH Files image, got $arch" >&2; exit 1; }
files_reference="docker.io/$(docker image inspect "fp-files-qual-files:$FP_QUAL_TAG" --format '{{index .RepoDigests 0}}')"
[[ "$files_reference" == *@sha256:* ]]
echo "Files image $files_reference"

step "Bootstrap the isolated platform"
mkdir -p "$FP_SECRETS_DIR"
docker run --rm --network none -v "$FP_SECRETS_DIR:/owner" -v "$PWD/components/deploy/owner-dev-secrets.py:/generate.py:ro" \
    "$python_image" python /generate.py "$(id -u)" "$(id -g)"
# Same generator as owner-dev; this installation uses its own loopback ports.
docker run --rm --network none -v "$FP_SECRETS_DIR:/owner" "$python_image" python -c '
import json, os
from pathlib import Path
for role in ("app", "admin"):
    path = Path("/owner", role, "gateway.json")
    text = path.read_text().replace(":18443", ":38443").replace(":18444", ":38444")
    stat = path.stat(); path.write_text(text); os.chown(path, stat.st_uid, stat.st_gid)'
mkdir -p "$FP_SECRETS_DIR/application-inputs"
chmod 0750 "$FP_SECRETS_DIR/application-inputs"
configure storage
docker volume create "$storage_volume" >/dev/null
docker run --rm --network none -v "$storage_volume:/data" --entrypoint sh "$postgres_image" -ec \
    'mkdir -p /data/fuzzypeanut-files && chown -R 999:999 /data && chmod 0700 /data'
configure publisher
configure fixture-names
dc up -d --wait postgres
network="${project}_postgres"
docker run --rm --network "$network" --user 999:999 --entrypoint sh -v "$FP_SECRETS_DIR/operator:/bootstrap:ro" \
    -v "$PWD/components/deploy/helm/fuzzypeanut/provision-db.sh:/etc/fp/provision-db.sh:ro" "$postgres_image" -ec '
    export PGHOST=postgres PGSSLMODE=verify-full PGSSLROOTCERT=/bootstrap/ca.crt PGUSER=postgres PGPASSWORD="$(cat /bootstrap/admin-password)"
    for service in identity fp_auth authorization audit registry; do
        sh /etc/fp/provision-db.sh "$service" "/bootstrap/$service-migration-password" "/bootstrap/$service-runtime-password" >/dev/null
    done'
operator identity identity migrate
operator fp-auth fp_auth migrate
operator authorization authorization migrate
operator audit audit migrate
operator registry registry catalog migrate
for key in owner-app owner-admin owner-accounts fp.local.provider; do
    operator identity identity workload-key admit qualification "$key" "/bootstrap/$key.pub" >/dev/null
done
for key in owner-app owner-admin owner-delegate; do
    operator authorization authorization workload-key admit qualification "$key" "/bootstrap/$key.pub" >/dev/null
done
operator audit audit workload-key admit qualification owner-admin /bootstrap/owner-admin.pub >/dev/null
operator identity identity operator qualification add-provider fp_auth urn:fp:auth:local fp.local.provider >/dev/null
operator identity identity operator qualification enable-provider fp_auth >/dev/null
actor=$(operator identity identity operator qualification create-user 'Files qualification owner')
dc run --no-deps --rm -T -v "$FP_SECRETS_DIR/operator:/bootstrap:ro" -v "$FP_SECRETS_DIR/credentials:/enrollment:ro" \
    -e FP_DATABASE_URL_FILE=/bootstrap/identity-url identity operator qualification bootstrap-enrollment "$actor" fp_auth /enrollment/enrollment-invitation >/dev/null
docker run --rm --network none -v "$FP_SECRETS_DIR/operator:/bootstrap" "$python_image" python -c '
import json, os, sys
from pathlib import Path
p = Path("/bootstrap"); actor = sys.argv[1]; org = "owner-development"
actions = [a for a in json.loads((p/"actions.json").read_text()) if a != "org.fuzzypeanut.calendar.read"]
entitlements = [dict(actorId=actor, action=a, effect="allow", resource=dict(organizationId=org,
    owner="fp.audit" if a == "platform.audit.read" else "fp.authorization",
    type="platform.audit" if a == "platform.audit.read" else "platform.organization",
    id="records" if a == "platform.audit.read" else org, capabilityVersion="1.0.0")) for a in actions]
(p/"policy.json").write_text(json.dumps(dict(organization={"allow": actions}, members={actor: {"scopes": {"allow": actions}}},
    groups={}, entitlements=entitlements)))
os.chown(p/"policy.json", int(sys.argv[2]), 999); (p/"policy.json").chmod(0o640)' "$actor" "$(id -u)"
operator authorization authorization install-policy qualification owner-development 0 /bootstrap/policy.json >/dev/null
admit_registry_keys() {
    local org=$1 key
    for key in owner-app owner-admin; do
        operator registry registry catalog controller-key admit-gateway "$key" "$org" default "/bootstrap/$key.pub" >/dev/null
    done
    operator registry registry catalog controller-key admit owner-controller "$org" default /bootstrap/owner-controller.pub >/dev/null
    operator registry registry catalog controller-key admit-activator owner-activator "$org" default /bootstrap/owner-activator.pub >/dev/null
}
admit_registry_keys owner-development
operator registry registry catalog controller-key admit-admin owner-registry owner-development default /bootstrap/owner-registry.pub >/dev/null
operator registry registry catalog trust 0 /bootstrap/publisher-trust.json >/dev/null
dc up -d --wait postgres identity fp-auth admin-auth authorization audit registry app admin activator storage
FP_CONNECTED_ID=$(docker network inspect "${project}_connected" --format '{{.Id}}')
storagenet=$(docker network inspect "${project}_storagenet" --format '{{.Id}}')
# Files' external storage profile (PRD 0048 increment 2): an internal network with no member, as the installer makes it.
docker network create --internal --subnet 198.18.128.0/24 "${project}_externalnet" >/dev/null
externalnet=$(docker network inspect "${project}_externalnet" --format '{{.Id}}')
pass "isolated Compose platform $commit bootstrapped with standalone fp-auth and Files image $files_reference ($arch)"

step "Stage and verify the signed Files package"
artifact=$(mktemp -d "$state/artifact.XXXXXX")
container=$(docker create --network none "fp-files-qual-files-web:$FP_QUAL_TAG" /unused)
docker cp "$container:/dist/main.js" "$artifact/main.js" >/dev/null
docker rm "$container" >/dev/null
docker save "fp-files-qual-files:$FP_QUAL_TAG" | docker run --rm -i --network none --user "$(id -u):$(id -g)" \
    -v "$FP_SECRETS_DIR/packages:/packages" --entrypoint tar "$postgres_image" --skip-old-files -xf - -C /packages \
    --strip-components=2 --no-same-owner blobs/sha256
docker run --rm --network none -v "$FP_SECRETS_DIR:/owner" -v "$artifact:/artifacts:ro" -v "$files:/files:ro" \
    -e FP_PUBLISHER_KEY=/owner/ca/publisher.key "$python_image" sh -ec '
    python -B /files/package.py /owner "$1" /artifacts/main.js /owner/operator/publisher-trust.json
    chown -R "$2:999" /owner/operator/files-manifest.json /owner/operator/files-approval.json /owner/packages
    chmod 0640 /owner/operator/files-manifest.json /owner/operator/files-approval.json' sh "$files_reference" "$(id -u)"
candidate=$(operator registry registry catalog stage /bootstrap/files-manifest.json /packages "$arch" | jq -er .candidate)
echo "Candidate $candidate"
pass "Registry verified the publisher signature and staged OCI, frontend and contract bytes as $candidate"

step "Provision the Files database"
configure database
docker run --rm --network "$network" --user 999:999 --entrypoint sh -v "$FP_SECRETS_DIR/operator:/bootstrap:ro" \
    -v "$PWD/components/deploy/helm/fuzzypeanut/provision-db.sh:/provision.sh:ro" "$postgres_image" -ec '
    export PGHOST=postgres PGSSLMODE=verify-full PGSSLROOTCERT=/bootstrap/ca.crt PGUSER=postgres PGPASSWORD="$(cat /bootstrap/admin-password)"
    sh /provision.sh files /bootstrap/files-migration-password /bootstrap/files-runtime-password >/dev/null'
docker run --rm --network "$network" --read-only --cap-drop ALL --security-opt no-new-privileges \
    -v "$FP_SECRETS_DIR/operator/files-url:/bootstrap/url:ro" -v "$FP_SECRETS_DIR/operator/ca.crt:/bootstrap/ca.crt:ro" \
    -e FP_DATABASE_URL_FILE=/bootstrap/url "fp-files-qual-files:$FP_QUAL_TAG" migrate

# Install Files for one organization on one adapter and print "FENCE HOST PRINCIPAL".
prepare_files() {
    local org=$1 request=$2 target=$3 authorization=${4:-https://authorization:8443} generation fence principal owner host
    configure policy "$org" "$actor" org.fuzzypeanut.files.workspace
    operator authorization authorization install-policy qualification "$org" 0 "/bootstrap/policy-$org.json" >/dev/null
    admit_registry_keys "$org"
    generation=$(operator registry registry catalog approve "$org" "$candidate" "$arch" 0 /bootstrap/files-approval.json | jq -er .generation)
    operator registry registry catalog intent "$org" "$candidate" "$arch" "$generation" "$request" >"$state/intent-$org.json"
    fence=$(operator registry registry catalog prepare-execution "$org" "$request" /packages | jq -er .fence)
    local handoff_json
    handoff_json=$(handoff "$target" "$org" "$request" "$fence")
    principal=$(jq -er .workloadIdentities.api <<<"$handoff_json")
    owner=$(printf '%s' "$org/$request/$fence" | sha256sum | cut -c1-32)
    host="fp-$(printf '%s' "$owner/api" | sha256sum | cut -c1-32)"
    # The Gateway names the approved platform manifest (handoff 1.11), not the signed index reference.
    configure workload "$principal" "$host" "$candidate" "$(jq -er .workloads.api <<<"$handoff_json")" "$authorization"
    operator identity identity workload-key admit qualification "$principal" "/bootstrap/$principal.pub" >/dev/null
    echo "$fence $host $principal"
}
handoff() { dc exec -T controller /usr/local/bin/fp-deployment-controller inspect-handoff "$@"; }
reconcile() { dc exec -T controller /usr/local/bin/fp-deployment-controller reconcile-connected compose "$@" 2>&1; }

step "Install Files through the controller on Compose"
dc up -d --wait --no-deps controller
org="files-qual"
request="files-qual-$fixture"
prepare_files "$org" "$request" compose >"$state/install-$org"
read -r fence host principal <"$state/install-$org"
jq -e '(.workloadSecrets | keys) == ["api"] and (.workloadSecrets.api | sort) == ["files-external-storage-credential","files-storage-credential"]
    and (.workloadEgress | keys) == ["api"] and (.workloadEgress.api | sort) == ["files-external-storage","files-object-storage"]' "$state/intent-$org.json" >/dev/null
pass "signed intent carries workloadSecrets and workloadEgress names from the manifest, with no values"
scope=$(dc exec -T controller /usr/local/bin/fp-deployment-controller application-scope "$org" org.fuzzypeanut.files | tr -d '\r')
dc restart identity authorization app >/dev/null

expect_refusal() {
    local expected=$1 outcome
    if outcome=$(reconcile "$org" "$request" "$fence"); then echo "Expected $expected, reconcile succeeded" >&2; return 1; fi
    [[ "$outcome" == *"$expected"* ]] || { echo "Expected $expected, got: $outcome" >&2; return 1; }
    [[ -z "$(docker ps -aq --filter "name=^$host\$")" ]] || { echo "Workload exists after $expected" >&2; return 1; }
}
expect_refusal ADAPTER_CONFIGURATION
configure approvals "$storagenet" "$externalnet" some-other-org
expect_refusal WORKLOAD_POLICY
configure approvals "$storagenet" "$externalnet" "$org"
expect_refusal APPLICATION_INPUT_UNAVAILABLE
configure inputs "$scope" "$(id -u)" secret
expect_refusal APPLICATION_INPUT_UNAVAILABLE
configure inputs "$scope" "$(id -u)" egress
expect_refusal APPLICATION_INPUT_UNAVAILABLE
configure inputs "$scope" "$(id -u)" world
expect_refusal APPLICATION_INPUT_UNAVAILABLE
pass "controller refused to start Files without an operator policy, without approval for this organization, with a missing secret or destination document, and with world-readable inputs"
configure inputs "$scope" "$(id -u)"
reconcile "$org" "$request" "$fence" | tail -1
inspection=$(docker inspect "$host")
jq -e --arg root "$FP_SECRETS_DIR/application-inputs/$scope" --arg storagenet "$storagenet" --arg externalnet "$externalnet" --arg connected "$FP_CONNECTED_ID" '.[0] as $c |
    ([$c.Mounts[] | select(.Destination | startswith("/run/fp/application/")) | {d: .Destination, s: .Source, rw: .RW}] | sort_by(.d)) ==
      [{d:"/run/fp/application/egress/files-external-storage.json", s:($root+"/egress.files-external-storage.json"), rw:false},
       {d:"/run/fp/application/egress/files-object-storage.json", s:($root+"/egress.files-object-storage.json"), rw:false},
       {d:"/run/fp/application/secrets/files-external-storage-credential", s:($root+"/secret.files-external-storage-credential"), rw:false},
       {d:"/run/fp/application/secrets/files-storage-credential", s:($root+"/secret.files-storage-credential"), rw:false}]
    and ([$c.NetworkSettings.Networks[].NetworkID] | sort) == ([$storagenet, $externalnet, $connected] | sort)
    and $c.HostConfig.ReadonlyRootfs and $c.Config.User == "999:999"' <<<"$inspection" >/dev/null
key_value=$(jq -er .secretAccessKey "$FP_SECRETS_DIR/application-inputs/$scope/secret.files-storage-credential")
# All logs are read first. In a pipeline, grep -q stops at a match, and the failed writer would then hide the leak.
logs=$(dc logs --no-color controller activator 2>&1)
if grep -F -- "$key_value" <<<"$logs" >/dev/null; then echo "Secret value appeared in controller logs" >&2; exit 1; fi
if grep -rq "$key_value" "$state/intent-$org.json" "$FP_SECRETS_DIR/packages" "$FP_SECRETS_DIR/operator/files-manifest.json"; then echo "Secret value in package or intent" >&2; exit 1; fi
pass "approved inputs mounted read-only at /run/fp/application, exactly the connected and approved egress networks attached, and the storage secret absent from manifest, intent and controller logs"
for attempt in $(seq 1 30); do
    if dc exec -T activator /usr/local/bin/fp-deployment-controller activate-connected compose "$org" "$request" "$fence" >/dev/null 2>&1; then break; fi
    [[ "$attempt" == 30 ]] && { docker logs --tail 40 "$host"; exit 1; }
    sleep 1
done
pass "Files passed fresh mTLS readiness (database and approved storage) and was activated through the signed lifecycle"

# Chunk objects stored for ORG in the approved storage, read directly from the server's data volume.
stored() {
    local namespace
    namespace=$(printf '%s' "$1" | sha256sum | cut -c1-32)
    docker run --rm --network none -v "$storage_volume:/data:ro" --entrypoint sh "$postgres_image" -ec \
        "find /data/fuzzypeanut-files/files/$namespace -type f 2>/dev/null | wc -l"
}

step "Chromium through the signed Shell"
cp "$FP_SECRETS_DIR/credentials/enrollment-invitation" "$state/enrollment-invitation"
# Wait until a restarted workload answers its mTLS health endpoint with the Gateway's client identity.
healthy() {
    docker run --rm --network "$2" -v "$FP_SECRETS_DIR/app:/app:ro" "$python_image" python -c '
import ssl, sys, time, urllib.request
context = ssl.create_default_context(cafile="/app/ca.crt")
context.load_cert_chain("/app/client.pem")
for _ in range(60):
    try:
        urllib.request.urlopen(f"https://{sys.argv[1]}:8080/health", context=context, timeout=3)
        sys.exit(0)
    except Exception:
        time.sleep(1)
sys.exit("workload did not become healthy")' "$1"
}
source tools/installer/tests/browser.sh
browser() {
    browser_app_port=38443 browser_admin_port=38444 browser_run \
        -e FILES_APP_ORIGIN=https://fp-app.localhost:38443 -e FILES_ADMIN_ORIGIN=https://fp-admin.localhost:38444 \
        -e FILES_ORGANIZATION="$1" -e FILES_APP_ADDRESS="${FILES_APP_ADDRESS:-}" -v "$state:/state" -v "$evidence:/evidence" \
        -v "$here/browser.mjs:/fixture-test/files.mjs:ro" -- /fixture-test/files.mjs "$2" |
        tee -a "$evidence/qualification.txt" || { docker logs --tail 40 "$host" 2>&1 || true; return 1; }
}
browser "$org" enroll
browser owner-development denied
browser "$org" files
[[ "$(stored "$org")" -ge 3 ]] || { echo "Expected stored chunk objects for $org" >&2; exit 1; }
pass "uploaded content was stored as chunk objects in the organization's namespace of the approved S3-compatible storage"
docker restart "$host" >/dev/null
healthy "$host" "${project}_connected"
browser "$org" persisted
pass "Compose leg complete"

if [[ "${FP_FILES_QUAL_K3S:-0}" == 1 ]]; then
    # shellcheck source=k3s.sh
    source "$here/k3s.sh"
    qualify_k3s
fi
echo 'PASS signed Files qualification'
