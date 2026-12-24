#!/usr/bin/env bash
# Build a throwaway signed Files manifest from the current sources and validate it against the platform schema
# (FP_PLATFORM_DIR, the platform checkout tests/compat.sh fetches) and its authoritative Office contract.
set -euo pipefail
python=python@sha256:168d3a5d10f2152f8e8d77b6843ac82c22a846cfefeef7afdf9aa630404e82a7
cd "$(dirname "$0")/.."
platform=$(cd "${FP_PLATFORM_DIR:?Set FP_PLATFORM_DIR to a platform checkout, or run bash tests/compat.sh}" && pwd)
dist=${FP_TEST_DIST:?Set FP_TEST_DIST to the built module}
docker run --rm --network bridge -v "$PWD:/files:ro" -v "$platform/contracts:/contracts:ro" -v "$dist:/dist:ro" "$python" sh -ec '
    pip install -q --disable-pip-version-check --no-cache-dir --require-hashes -r /files/tests/manifest-requirements.lock >/dev/null
    work=$(mktemp -d); mkdir -p "$work/operator" "$work/ca" "$work/packages"
    openssl genpkey -algorithm ED25519 -out "$work/ca/publisher.key"
    public=$(openssl pkey -in "$work/ca/publisher.key" -pubout -outform DER | tail -c 32 | base64 | tr "+/" "-_" | tr -d "=")
    printf "{\"org.fuzzypeanut.fixture-key\":{\"publisher\":\"org.fuzzypeanut\",\"namespace\":\"org.fuzzypeanut\",\"status\":\"active\",\"public_key\":\"%s\"}}" "$public" > "$work/trust.json"
    printf "fixture-oci-manifest" > "$work/image"; digest=$(sha256sum "$work/image" | cut -d" " -f1); cp "$work/image" "$work/packages/$digest"
    python -B /files/package.py "$work" "localhost/fuzzypeanut-files@sha256:$digest" /dist/main.js "$work/trust.json"
    python -B - "$work/operator/files-manifest.json" <<PY
import json, sys
from jsonschema import Draft202012Validator
schema = json.load(open("/contracts/plugin-manifest.schema.json"))
manifest = json.load(open(sys.argv[1]))
errors = sorted(Draft202012Validator(schema, format_checker=Draft202012Validator.FORMAT_CHECKER).iter_errors(manifest), key=lambda e: e.path)
for error in errors: print("SCHEMA", list(error.path), error.message[:200])
assert not errors
assert manifest["publisher"] == "org.fuzzypeanut" and manifest["id"].startswith("org.fuzzypeanut.") \
    and "org.example" not in json.dumps(manifest), (manifest["publisher"], manifest["id"])  # PRD 0040 R-12
assert manifest["version"] == "1.0.0-dev.16", manifest["version"]
print("PASS signed Files manifest validates against the platform manifest schema")
caps = manifest["capabilities"]
office = open("/contracts/capabilities/office-resources.openapi.json", "rb").read()
assert open("/files/office-resources.openapi.json", "rb").read() == office, "Files copy of the Office interface differs from the authoritative contract"
assert [(c["id"], c["version"], c["route"]) for c in caps["provided"]] == [("org.fuzzypeanut.files.resources", "1.0.0", "workspace"), ("org.fuzzypeanut.files.webdav", "1.0.0", "workspace")]
assert caps["provided"][1]["contract"] == {r["id"]: r for r in manifest["registrations"]["routes"]}["workspace"]["contract"]
print("PASS Files provides org.fuzzypeanut.files.webdav 1.0.0 on its workspace route (PRD 0048)")
assert caps["consumed"] == [] and manifest["dependencies"] == []
[point] = manifest["registrations"]["extensionPoints"]
editors = open("/files/office-editors.schema.json", "rb").read()
assert point == {"id": "org.fuzzypeanut.files.office-editors", "version": "1.0.0",
                 "contract": {"path": "/office-editors.schema.json",
                              "digest": "sha256:" + __import__("hashlib").sha256(editors).hexdigest()}}
routes = {r["id"]: r for r in manifest["registrations"]["routes"]}
assert routes["administration"]["prefix"] == routes["workspace"]["prefix"] + "/admin"
assert routes["administration"]["permission"] == "org.fuzzypeanut.files.administer" != routes["workspace"]["permission"]
requests = {r["id"]: r["optional"] for r in manifest["permissions"]["requests"]}
assert requests == {"org.fuzzypeanut.files.workspace": False, "org.fuzzypeanut.files.administer": True}, requests
print("PASS storage administration is a separate, optional permission on its own nested route (PRD 0047)")
[service] = manifest["services"]
from pathlib import Path
assert service["migration"] == {"targetRevision": max(p.name[:4] for p in Path("/files/migrations").glob("*.sql")), "mode": "expand"}
declared = manifest["settings"]
assert len(declared) == 7 and {s["id"] for s in declared} == {"org.fuzzypeanut.files." + suffix for suffix in
    ("trash-days", "keep-revisions", "revision-days", "default-quota", "storage-used", "member-quota", "external-folders")}
for field in declared:
    if field["id"].endswith((".member-quota", ".external-folders")):
        assert field["levels"] == ["organization"] and field["editor"] == "application" and field["private"] is True
        assert "rule" not in field and "readOnly" not in field
        if field["id"].endswith(".member-quota"):
            assert field["type"] == "number" and field["perResource"] == "org.fuzzypeanut.files.member"
        else:
            assert field["type"] == "list" and field["referenceType"] == "org.fuzzypeanut.files.external-folder"
            assert "organization" in field["title"].lower()
        continue
    if field["id"].endswith(".storage-used"):
        assert field["levels"] == ["personal"] and field["type"] == "number" and field["readOnly"] is True
        assert "rule" not in field
        continue
    expected = ["server", "organization"] + ([] if field["id"].endswith(".default-quota") else ["personal"])
    assert field["levels"] == expected and field["type"] == "number" and field["rule"] == "limit"
print("PASS the signed package declares retention limits and storage defaults at their own levels and targets the newest migration")
assert service["secretRefs"] == ["files-storage-credential", "files-external-storage-credential"], service["secretRefs"]
assert service["egressProfiles"] == ["files-object-storage", "files-external-storage"], service["egressProfiles"]
assert routes["administration"]["methods"] == ["GET", "POST", "PUT", "DELETE"]
print("PASS E-1 Files requests the operator-approved external storage profile and credential; external folders are administered on the administration route (PRD 0048)")
print("PASS Files declares a signed editor extension point without a reverse Office dependency")
PY'
