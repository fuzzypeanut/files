"""Prepare the independently signed Files archive from exact local build outputs.

Usage: package.py ROOT IMAGE@DIGEST FRONTEND_MAIN_JS TRUST_FILE [VERSION [FRONTEND_NOTICES]]
ROOT contains operator/, ca/<publisher key> and packages/ (staged blobs), as for Contacts."""
import base64
from hashlib import sha256
import json
import os
from pathlib import Path
import subprocess
import sys

root, image, frontend, original_trust, *releases = sys.argv[1:]
version = releases[0] if releases else "1.0.0-dev.17"
root = Path(root)
operator = root / "operator"
private = Path(os.environ.get("FP_PUBLISHER_KEY", root / "ca" / "publisher.key"))
packages = root / "packages"
publisher = "org.fuzzypeanut"
plugin = publisher + ".files"
action = plugin + ".workspace"
administer = plugin + ".administer"
key_id = os.environ.get("FP_PUBLISHER_KEY_ID", publisher + ".fixture-key")
here = Path(__file__).parent
os.umask(0o077)

def openssl(*args):
    return subprocess.check_output(["openssl", *map(str, args)])

def encoded(value):
    return base64.urlsafe_b64encode(value).decode().rstrip("=")

def stage(content):
    digest = sha256(content).hexdigest()
    path = packages / digest
    if not path.exists():
        path.write_bytes(content)
        path.chmod(0o444)
    return "sha256:" + digest

public = openssl("pkey", "-in", private, "-pubout", "-outform", "DER")[-32:]
trust = json.loads(Path(original_trust).read_text())
entry = dict(publisher=publisher, namespace=publisher, status="active", public_key=encoded(public))
if trust.get(key_id) != entry:
    raise SystemExit("Existing publisher trust requires review.")
repository, digest = image.split("@")
if not (packages / digest.removeprefix("sha256:")).is_file():
    raise SystemExit("The exact OCI manifest is missing.")
health = dict(path="/health", timeoutSeconds=2, periodSeconds=10)
api = (here / "files.openapi.json").read_bytes()
admin = (here / "files-admin.openapi.json").read_bytes()
resources = (here / "files-resources.openapi.json").read_bytes()
editors = (here / "office-editors.schema.json").read_bytes()
manifest = {
    "schemaVersion": "1.0.0",
    "id": plugin,
    "name": "Files",
    "description": "Store, organize, find and preview your files.",
    "publisher": publisher,
    "version": version,
    "license": "Apache-2.0",
    "category": "application",
    "platform": ">=1.0.0 <2.0.0",
    "sdks": {"rust": ">=0.1.0 <0.2.0", "typescript": ">=0.1.0 <0.2.0"},
    "dependencies": [],
    # PRD 0068. Removing a local choice restores the inherited policy.
    "settings": [
        {"id": plugin + ".trash-days", "title": "Days before trash is deleted", "type": "number",
         "levels": ["server", "organization", "personal"], "rule": "limit",
         "description": "Keep trash for 1 to 365 days. The default is 30 days, subject to both limits."},
        {"id": plugin + ".keep-revisions", "title": "Versions to keep for each file", "type": "number",
         "levels": ["server", "organization", "personal"], "rule": "limit",
         "description": "Keep the newest 1 to 100 versions. The default is 25, subject to the maximum. A minimum number of days to keep older versions wins over this count, so more versions can be kept and use the member's quota. External folders always keep 25."},
        {"id": plugin + ".revision-days", "title": "Days to keep older versions", "type": "number",
         "levels": ["server", "organization", "personal"], "rule": "limit",
         "description": "Remove older versions after 1 to 3650 days. An administrator can cap the age even with no personal choice. An administrator's minimum keeps every version for that many days, even beyond the version count, and those versions use the member's quota. External folders are exempt from these limits. The latest version is always kept."},
        {"id": plugin + ".storage-used", "title": "Storage used in bytes", "type": "number",
         "levels": ["personal"], "readOnly": True,
         "description": "Stored file content including retained versions. Pending uploads are excluded."},
        {"id": plugin + ".member-quota", "title": "Individual storage quotas", "type": "number",
         "levels": ["organization"], "perResource": plugin + ".member", "private": True, "editor": "application",
         "description": "Set a member's quota or restore the default in Files under Storage administration."},
        {"id": plugin + ".external-folders", "title": "External folders for this organization", "type": "list",
         "levels": ["organization"], "referenceType": plugin + ".external-folder", "private": True, "editor": "application",
         "description": "Manage approved folders in Files under Storage administration. A folder can be set up without being shared with this member."},
        {"id": plugin + ".default-quota", "title": "Storage quota in bytes", "type": "number",
         "levels": ["server", "organization"], "rule": "limit",
         "description": "The member's quota includes their organization's override and follows the server cap. Lowering it does not delete files."},
    ],
    # Editors require Files. Their contributions to the signed point below add no reverse dependency.
    # PRD 0048: Files serves WebDAV for connected devices; the Gateway resolves it as the `webdav` DAV capability
    # (contracts/capabilities/dav-v1.md) on the workspace route.
    "capabilities": {"provided": [{"id": plugin + ".resources", "version": "1.0.0", "route": "workspace",
                                   "contract": {"path": "/files-resources.openapi.json", "digest": stage(resources)}},
                                  {"id": plugin + ".webdav", "version": "1.0.0", "route": "workspace",
                                   "contract": {"path": "/files.openapi.json", "digest": stage(api)}}],
                     "consumed": []},
    # PRD 0047: storage administration is a separate, optional permission on its own route. Installation admits it
    # only to the group the administrator names for it, never with the members' workspace access.
    "permissions": {"definitions": [{"id": action, "description": "Store and organize your own files in this organization"},
                                    {"id": administer, "description": "Administer storage limits and external storage folders of this organization's Files"}],
                    "requests": [{"id": action, "optional": False}, {"id": administer, "optional": True}]},
    "services": [{"id": "api", "image": {"repository": repository, "digest": digest}, "port": 8080,
                  "health": {"liveness": health, "readiness": health}, "resources": {"cpuMillis": 500, "memoryMiB": 256},
                  "storage": {"database": True}, "migration": {"targetRevision": "0010", "mode": "expand"},
                  # Operator-provisioned: the object-storage credential and the approved storage destination, and (PRD 0048)
                  # the approved external destinations with their credentials, which may be empty.
                  "secretRefs": ["files-storage-credential", "files-external-storage-credential"],
                  "egressProfiles": ["files-object-storage", "files-external-storage"]}],
    "registrations": {"routes": [{"id": "workspace", "prefix": "/api/v1/plugins/" + plugin, "service": "api",
                                   "methods": ["GET", "POST", "PUT", "DELETE"], "permission": action,
                                   "contract": {"path": "/files.openapi.json", "digest": stage(api)}},
                                  # Nested under the workspace prefix; the Registry resolves the longest prefix.
                                  {"id": "administration", "prefix": "/api/v1/plugins/" + plugin + "/admin", "service": "api",
                                   "methods": ["GET", "POST", "PUT", "DELETE"], "permission": administer,
                                   "contract": {"path": "/files-admin.openapi.json", "digest": stage(admin)}}],
                      "extensionPoints": [{"id": plugin + ".office-editors", "version": "1.0.0",
                                           "contract": {"path": "/office-editors.schema.json", "digest": stage(editors)}}],
                      "resourceTypes": []},
    "events": {"published": [], "subscribed": []},
    "upgrade": {"from": ">=1.0.0-dev.1 <2.0.0", "strategy": "compatible"},
    "integrity": {"keyId": key_id},
}
manifest["frontend"] = {"entrypoint": "/main.js", "mountApi": ">=1.0.0 <2.0.0",
                        "assets": [{"path": "/main.js", "digest": stage(Path(frontend).read_bytes())}]}
# The release workflow supplies the generated browser bundle. The local installer
# still accepts a development module on its own.
if len(releases) > 1:
    from tools.release import FRONTEND_NOTICES, verify_frontend
    notices = Path(releases[1])
    verify_frontend(notices)
    manifest["frontend"]["assets"].extend(
        {"path": "/" + name, "digest": stage((notices / name).read_bytes())} for name in FRONTEND_NOTICES)
signed = root / "ca" / "files-manifest.payload"
signed.write_bytes(json.dumps(manifest, sort_keys=True, separators=(",", ":")).encode())
manifest["integrity"]["signature"] = encoded(openssl("pkeyutl", "-sign", "-rawin", "-inkey", private, "-in", signed))
(operator / "files-manifest.json").write_text(json.dumps(manifest))
grants = [action, administer]
(operator / "files-approval.json").write_text(json.dumps({"grants": grants, "frontend": True}))
print(f"Prepared {plugin} {version}")
