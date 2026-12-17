"""Operator steps for the isolated signed Files qualification. Synthetic keys, accounts and files only.

Runs as root in a disposable container with the installation secrets at /owner.
  publisher                       create the fixture publisher key and Registry trust
  database                        create Files database role passwords and the migration URL
  policy ORG ACTOR [ACTION...]    grant ACTOR the listed application actions in ORG
  workload PRINCIPAL HOST CANDIDATE IMAGE [AUTHORIZATION_ORIGIN [DATABASE_HOST]]
                                  workload credentials, readiness trust and the Gateway route
  inputs SCOPE UID [secret|egress|world] [host=HOST]
                                  application inputs; the optional fault omits or exposes one
  approvals NETWORK EXTERNAL_NETWORK ORG [ORG...]
                                  controller approval policy for Files' secrets and egress profiles
  storage                         TLS certificate and root keys for the disposable S3-compatible server
  fixture-names                   add <name>.fp-fixture names to the PostgreSQL and Authorization
                                  certificates so K3s workloads reach them through fixture Services
"""
import base64
import json
import os
from pathlib import Path
import secrets
import shutil
import subprocess
import sys

root = Path("/owner")
operator = root / "operator"
os.umask(0o077)
FILES = "org.fuzzypeanut.files"
FILES_ACTION = FILES + ".workspace"
ROUTES = {FILES_ACTION: (FILES, "workspace")}


def openssl(*args):
    return subprocess.run(["openssl", *map(str, args)], cwd=root, check=True, capture_output=True).stdout


def secure(path, value, mode=0o640, owner=-1):
    path.write_bytes(value if isinstance(value, bytes) else (value if isinstance(value, str) else json.dumps(value)).encode())
    os.chown(path, owner, 999)
    path.chmod(mode)


def encoded(value):
    return base64.urlsafe_b64encode(value).decode().rstrip("=")


def certificate(name, hosts, directory, purpose="serverAuth"):
    names = ",".join(f"DNS:{host}" for host in hosts)
    (root / "ca" / f"{name}.ext").write_text(f"subjectAltName={names}\nextendedKeyUsage={purpose}\nbasicConstraints=critical,CA:FALSE\n")
    openssl("req", "-new", "-newkey", "rsa:2048", "-nodes", "-subj", f"/CN={hosts[0][:60]}",
            "-keyout", directory / "tls.key", "-out", root / "ca" / f"{name}.csr")
    openssl("x509", "-req", "-in", root / "ca" / f"{name}.csr", "-CA", "ca/cert.crt", "-CAkey", "ca/private.key",
            "-CAcreateserial", "-days", "2", "-extfile", root / "ca" / f"{name}.ext", "-out", directory / "tls.crt")


command, *args = sys.argv[1:]
if command == "publisher":
    key = root / "ca" / "publisher.key"
    if not key.exists():
        openssl("genpkey", "-algorithm", "ED25519", "-out", key)
    public = openssl("pkey", "-in", key, "-pubout", "-outform", "DER")[-32:]
    secure(operator / "publisher-trust.json", {"org.fuzzypeanut.fixture-key": dict(
        publisher="org.fuzzypeanut", namespace="org.fuzzypeanut", status="active", public_key=encoded(public))})
elif command == "database":
    for role in ("migration", "runtime"):
        path = operator / f"files-{role}-password"
        if not path.exists():
            secure(path, secrets.token_urlsafe(32))
    password = (operator / "files-migration-password").read_text()
    secure(operator / "files-url", f"postgresql://fp_files_migration:{password}@postgres/fp_files?sslrootcert=/bootstrap/ca.crt")
elif command == "policy":
    organization, actor, *actions = args
    ceiling_path = root / "authorization" / "ceiling.json"
    ceiling = json.loads(ceiling_path.read_text())
    ceiling["allow"] = list(dict.fromkeys(ceiling["allow"] + actions))
    secure(ceiling_path, ceiling)
    entitlements = [dict(actorId=actor, action=action, effect="allow", resource=dict(organizationId=organization,
        owner=ROUTES[action][0], type="platform.route", id=ROUTES[action][1], capabilityVersion="1.0.0")) for action in actions]
    secure(operator / f"policy-{organization}.json", dict(organization={"allow": actions}, groups={},
        members={actor: {"scopes": {"allow": actions}}}, entitlements=entitlements))
elif command == "workload":
    principal, host, candidate, image, *rest = args
    authorization = rest[0] if rest else "https://authorization:8443"
    database = rest[1] if len(rest) > 1 else "postgres"
    bundle = root / "workload-credentials" / principal
    bundle.mkdir(parents=True, exist_ok=True)
    os.chown(bundle, -1, 999)
    bundle.chmod(0o750)
    extra = [f"{host}.fp-workloads.svc.cluster.local", f"{host}.fp-workloads.svc"]
    certificate("files-workload", [host, *extra], bundle)
    openssl("genpkey", "-algorithm", "ED25519", "-outform", "DER", "-out", bundle / "readiness.pk8")
    shutil.copyfile(root / "development-ca.crt", bundle / "gateway-ca.crt")
    password = (operator / "files-runtime-password").read_text()
    secure(bundle / "application.json", dict(databaseUrl=f"postgresql://fp_files_runtime:{password}@{database}/fp_files",
        authorizationOrigin=authorization, workloadIdentity=principal))
    for name in ("tls.key", "tls.crt", "readiness.pk8", "gateway-ca.crt"):
        os.chown(bundle / name, -1, 999)
        (bundle / name).chmod(0o640)
    public = openssl("pkey", "-inform", "DER", "-in", bundle / "readiness.pk8", "-pubout").decode()
    secure(operator / f"{principal}.pub", public)
    identity = root / "identity"
    secure(identity / f"{principal}.pub", public)
    trust = json.loads((identity / "trust.json").read_text())
    trust[principal] = {"public_key_file": f"/run/fp/{principal}.pub", "scopes": ["identity:workload-readiness"]}
    secure(identity / "trust.json", trust)
    app = root / "app"
    if not (app / "client.pem").exists():
        client = root / "ca" / "app-client"
        client.mkdir(exist_ok=True)
        certificate("app-client", ["owner-app-probe"], client, "clientAuth")
        secure(app / "client.pem", (client / "tls.crt").read_bytes() + (client / "tls.key").read_bytes())
    config = json.loads((app / "gateway.json").read_text())
    config["workloads"][principal] = dict(origin=f"https://{host}:8080", caFile="/run/fp/ca.crt",
        clientIdentityFile="/run/fp/client.pem", candidate=candidate, image=image)
    secure(app / "gateway.json", config)
elif command == "inputs":
    scope, uid, *options = args
    storage_host = next((o.split("=", 1)[1] for o in options if o.startswith("host=")), "storage")
    fault = [o for o in options if not o.startswith("host=")]
    directory = root / "application-inputs" / scope
    if directory.exists():
        shutil.rmtree(directory)
    directory.mkdir(parents=True)
    # The controller (group 999) must traverse the operator root to inspect metadata.
    os.chown(directory.parent, int(uid), 999)
    directory.parent.chmod(0o750)
    os.chown(directory, int(uid), 999)
    directory.chmod(0o750)
    storage = root / "storage"
    credential = dict(accessKeyId=(storage / "access").read_text().strip(), secretAccessKey=(storage / "secret").read_text().strip())
    destination = dict(endpoint=dict(host=storage_host, port=7070), ca=(root / "development-ca.crt").read_text(),
                       bucket="fuzzypeanut-files", prefix="files", memberQuotaBytes=2 * 1024 ** 3)
    files = {"secret.files-storage-credential": json.dumps(credential), "egress.files-object-storage.json": json.dumps(destination),
             # No external storage approved (PRD 0048 increment 2).
             "secret.files-external-storage-credential": "{}", "egress.files-external-storage.json": json.dumps({"destinations": []})}
    if fault == ["secret"]:
        del files["secret.files-storage-credential"]
    if fault == ["egress"]:
        del files["egress.files-object-storage.json"]
    for name, value in files.items():
        secure(directory / name, value, 0o444 if fault == ["world"] else 0o440, int(uid))
elif command == "approvals":
    network, external, *organizations = args
    secure(root / "controller" / "application-inputs.json", {
        "egressProfiles": {"files-object-storage": {"composeNetwork": network}, "files-external-storage": {"composeNetwork": external}},
        "approvals": [dict(organization=org, plugin=FILES, secretRefs=["files-storage-credential", "files-external-storage-credential"],
                           egressProfiles=["files-object-storage", "files-external-storage"])
                      for org in organizations]})
elif command == "storage":
    directory = root / "storage"
    directory.mkdir(exist_ok=True)
    certificate("storage", ["storage", "storage.fp-fixture"], directory)
    (directory / "access").write_text(secrets.token_hex(20))
    (directory / "secret").write_text(secrets.token_hex(32))
    # The storage server runs as 999:999 and reads its certificate, key and root credentials.
    for path in directory.iterdir():
        os.chown(path, 999, 999)
        path.chmod(0o400)
    os.chown(directory, 999, 999)
    directory.chmod(0o500)
elif command == "fixture-names":
    for name in ("postgres", "authorization"):
        directory = root / name
        certificate(name, [name, f"{name}.fp-fixture"], directory)
        os.chown(directory / "tls.crt", -1, 999)
        (directory / "tls.crt").chmod(0o640)
    # PostgreSQL accepts a key owned by its runtime UID with mode 0600.
    os.chown(root / "postgres" / "tls.key", 999, 999)
    (root / "postgres" / "tls.key").chmod(0o600)
    os.chown(root / "authorization" / "tls.key", -1, 999)
    (root / "authorization" / "tls.key").chmod(0o640)
else:
    raise SystemExit(__doc__)
