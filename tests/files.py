"""Files verification against the real Authorization service, PostgreSQL and a TLS S3-compatible server.

All identities and files are synthetic. Each phase prints PASS lines for the evidence log."""
import base64
import concurrent.futures
import hashlib
import http.client
import io
import json
import os
from pathlib import Path
import socket
import statistics
import subprocess
import sys
import threading
import time
from urllib.error import HTTPError, URLError
from urllib.parse import urlencode
from urllib.request import Request, urlopen
from uuid import uuid4
import ssl
import zipfile

root = Path("/fixture")
storage = Path("/storage/fuzzypeanut-files/files")
state_file = root / "files-state.json"
action = "org.fuzzypeanut.files.workspace"
administer = "org.fuzzypeanut.files.administer"
alice = "bffffa2f-48e8-4113-9d7c-d0c24c34b64e"
other = "46de3c9a-04d8-41ce-a54e-dde67e4dcbac"
carol = "7c1e2f4a-9b3d-4e6f-8a1b-2c3d4e5f6a7b"
WORKLOAD = "fp.workload." + "0" * 64
NAMES = {alice: "Alice Example", other: "Owen Other", carol: "Carol Example"}
base = "https://client:8080/api/v1/plugins/org.fuzzypeanut.files"
CHUNK = 4 * 1024 * 1024 - 64 * 1024
QUOTA = 2 * 1024 ** 3

def write(name, value):
    (root / name).write_text(value if isinstance(value, str) else json.dumps(value))

def load_state():
    return json.loads(state_file.read_text()) if state_file.exists() else {}

def save_state(**values):
    state = load_state()
    state.update(values)
    state_file.write_text(json.dumps(state))

def run(*args):
    return subprocess.check_output(args, cwd=root)

def resource(org, route="workspace"):
    return dict(organizationId=org, owner="org.fuzzypeanut.files", type="platform.route", id=route, capabilityVersion="1.0.0")

def policy(org, members, administrators=()):
    """Every member opens the workspace route; only ADMINISTRATORS hold the administration route (PRD 0047)."""
    return dict(organization={"allow": [action, administer]}, groups={},
                members={who: {"scopes": {"allow": [action] + ([administer] if who in administrators else [])}} for who in members},
                entitlements=[dict(actorId=who, action=action, effect="allow", resource=resource(org)) for who in members]
                + [dict(actorId=who, action=administer, effect="allow", resource=resource(org, "administration")) for who in administrators])

# The application's roles are named as the deployment controller names a plugin's: <database>_m and <database>_r.
def role_name(service, role):
    return {"migration": "m", "runtime": "r"}[role] if service == "files" else role


def prepare():
    for service, position in (("authorization", "first"), ("files", "second")):
        for role in ("migration", "runtime"):
            password = (root / f"{position}-{role}").read_text().strip()
            write(f"{service}-{role}", f"postgresql://fp_{service}_{role_name(service, role)}:{password}@postgres/fp_{service}?sslrootcert=/fixture/ca.crt")
    run("openssl", "genpkey", "-algorithm", "ED25519", "-out", "issuer.pem")
    run("openssl", "pkey", "-in", "issuer.pem", "-pubout", "-out", "issuer.pub")
    run("openssl", "genpkey", "-algorithm", "ED25519", "-outform", "DER", "-out", "readiness.pk8")
    run("openssl", "pkey", "-inform", "DER", "-in", "readiness.pk8", "-pubout", "-out", "readiness.pub")
    write("trust", {"fixture-issuer": {"public_key_file": "/run/fp/issuer.pub", "scopes": ["authorization:check"]},
                    WORKLOAD: {"public_key_file": "/run/fp/readiness.pub", "scopes": ["authorization:sharing-directory"]}})
    # Recipient discovery (contracts/recipient-discovery/v1.md): Authorization's broker, with the test-only Identity stub.
    run("openssl", "genpkey", "-algorithm", "ED25519", "-out", "sharing-identity.key")
    (root / "sharing-cursor.key").write_bytes(os.urandom(32))
    write("identity-names.json", NAMES)
    write("sharing-admission.json", [dict(issuer=WORKLOAD, route=resource(org), action=action, resourceType="node", groupIds=["files-team"])
                                     for org in ("org-first", "org-second")])
    server, organization, diagnose = ("platform.settings." + p for p in ("server.manage", "organization.manage", "diagnose"))
    write("ceiling", {"allow": [action, administer, server, organization, diagnose]})
    # Distinct interactive settings permissions. An ordinary workspace proof
    # remains insufficient even for someone entitled to manage Files.
    for org in ("org-first", "org-second"):
        grants = {alice: [server, organization, diagnose]}
        if org == "org-first":
            grants.update({other: [diagnose], carol: [organization]})
        managed = policy(org, list(grants), [alice])
        managed["organization"]["allow"].extend([server, organization, diagnose])
        for member, actions in grants.items():
            managed["members"][member]["scopes"]["allow"].extend(actions)
            place = dict(organizationId=org, owner="fp.authorization", type="platform.organization", id=org, capabilityVersion="1.0.0")
            managed["entitlements"].extend(dict(actorId=member, action=a, effect="allow", resource=place) for a in actions)
        write("managed-" + org, managed)
    # Scoped group membership: files-team is admitted for Files in org-first; carol is a member until withdrawn.
    for name, members, groups in (("policy-org-first", [alice, other, carol], ["files-team"]),
                                  ("policy-org-first-carol-out", [alice, other, carol], []),
                                  ("policy-org-first-revoked", [other, carol], [])):
        grouped = policy("org-first", members, [alice] if alice in members else [])
        grouped["groups"] = {"files-team": {}, "other-team": {}}
        grouped["members"][carol]["groupIds"] = groups
        grouped["sharing_directory"] = {"visibleAccounts": [alice, other, carol], "visibleGroups": {"files-team": "Files team", "other-team": "Other team"}}
        write(name, grouped)
    write("group-admission.json", [dict(organizationId="org-first", action=action, resource=resource("org-first"), groupIds=["files-team"])])
    # Upgrade only the operator policy. Neither individual nor group
    # entitlements are copied to a platform-wide permission.
    for name in ("bound", "withdrawn"):
        upgrade = json.loads((root / "policy-org-first").read_text())
        if name == "withdrawn":
            upgrade["members"][alice]["scopes"]["allow"].remove(administer)
            upgrade["entitlements"] = [item for item in upgrade["entitlements"] if item["action"] != administer]
        upgrade["organization"]["allow"].append(organization)
        if name == "bound":
            write("administration-ceilings", upgrade)
        upgrade["organization_settings_grants"] = [dict(
            plugin="org.fuzzypeanut.files",
            settings=dict(routeId="workspace", action=action),
            administration=dict(routeId="administration", action=administer))]
        write("administration-" + name, upgrade)
    write("policy-org-second", dict(policy("org-second", [alice]), sharing_directory={"visibleAccounts": [alice]}))
    write("gateway-ca.crt", (root / "ca.crt").read_text())
    write("application.json", dict(databaseUrl=(root / "files-runtime").read_text(), authorizationOrigin="https://fp-client:8443",
                                   workloadIdentity=WORKLOAD))
    write("files-object-storage.json", dict(endpoint=dict(host="storage", port=7070), ca=(root / "ca.crt").read_text(),
                                            bucket="fuzzypeanut-files", prefix="files", memberQuotaBytes=QUOTA))
    # TEST FIXTURE ONLY (PRD 0048 increment 2): the operator's external destinations. "fixture-external" is a second
    # bucket of the test storage server; "denied" names a host Files' network does not admit, as an egress policy would.
    write("files-external-storage.json", dict(destinations=[
        dict(id="fixture-external", name="Household bucket (test)", endpoint=dict(host="storage", port=7070),
             ca=(root / "ca.crt").read_text(), bucket="fuzzypeanut-external", prefix="household"),
        dict(id="denied", name="Denied by egress policy (test)", endpoint=dict(host="denied-destination", port=7070),
             ca=(root / "ca.crt").read_text(), bucket="unreachable")]))

def encoded(value):
    return base64.urlsafe_b64encode(value).decode().rstrip("=")

def token(*args, **options):
    """Authorization takes a delegation for five seconds at most. One whose signing took long is replaced."""
    for _ in range(10):
        asked = int(time.time())
        proof = delegation(*args, **options)
        if time.time() < asked + 2:
            break
    return proof

def delegation(org, who, admin=False, device=None, books=("personal",), settings_admin=False):
    """A synthetic Gateway delegation for the workspace route, or with ADMIN for the administration route. With DEVICE,
    a connected-device proof as Identity binds it (protocol DEVICE, scopes BOOKS)."""
    now = int(time.time())
    header = encoded(b'{"alg":"EdDSA","typ":"JWT"}')
    claims = encoded(json.dumps(dict(iss="fixture-issuer", aud="fp.authorization", sub=who, scope="authorization:check",
        iat=now, nbf=now, exp=now + 5, jti=str(uuid4()), organization_id=org, action=administer if admin else action,
        resource_owner="org.fuzzypeanut.files", resource_type="platform.route",
        resource_id="administration" if admin else "workspace", capability_version="1.0.0",
        **(dict(delegated_by="admin-gateway") if settings_admin else {}),
        **(dict(device_protocol=device, device_books=list(books)) if device else {}))).encode())
    payload = f"{header}.{claims}"
    from tempfile import NamedTemporaryFile
    with NamedTemporaryFile(dir=root) as message:
        message.write(payload.encode())
        message.flush()
        signed = run("openssl", "pkeyutl", "-sign", "-rawin", "-inkey", "issuer.pem", "-in", message.name)
    return payload + "." + encoded(signed)

def tls():
    context = ssl.create_default_context(cafile=root / "ca.crt")
    context.load_cert_chain(root / "tls.crt", root / "tls.key")
    return context

def request(method, path, body=None, who=alice, org="org-first", expected=200, headers=None, params=None, raw=None, binary=False, auth=True, admin=False, settings_admin=False):
    context = tls()
    all_headers = {"Authorization": "Bearer " + token(org, who, admin, settings_admin=settings_admin)} if auth else {}
    data = None
    if body is not None:
        all_headers["Content-Type"] = "application/json"
        data = json.dumps(body).encode()
    if raw is not None:
        all_headers["Content-Type"] = "application/octet-stream"
        data = raw
    all_headers.update(headers or {})
    target = base + path + ("?" + urlencode(params) if params else "")
    try:
        answer = urlopen(Request(target, method=method, headers=all_headers, data=data), context=context, timeout=300)
    except HTTPError as error:
        answer = error
    with answer:
        payload = answer.read()
        allowed = expected if isinstance(expected, (tuple, list, set)) else (expected,)
        assert answer.status in allowed, (method, path, answer.status, expected, payload[:300])
        if binary:
            return payload, answer.headers
        return json.loads(payload) if payload else None

api = request

def sha(data):
    return hashlib.sha256(data).hexdigest()

def upload(name, data, parent="root", **who):
    begun = api("POST", "/uploads", dict(parent=parent, name=name, size=len(data)), expected=201, **who)
    assert begun["chunkSize"] == CHUNK and begun["received"] == 0
    for offset in range(0, len(data), CHUNK):
        part = data[offset:offset + CHUNK]
        api("PUT", "/upload", raw=part, params=dict(id=begun["id"], offset=offset, sha256=sha(part)), **who)
    return api("POST", "/upload/complete", params=dict(id=begun["id"]), expected=201, **who)

def download(node, **who):
    return api("GET", "/content", params=dict(id=node), binary=True, **who)[0]

def children(parent="root", **params):
    who = {k: params.pop(k) for k in ("who", "org") if k in params}
    items, after = [], None
    while True:
        page = api("GET", "/nodes", params=dict(parent=parent, **params, **({"after": after} if after else {})), **who)
        items += page["items"]
        after = page["nextCursor"]
        if not after:
            return items, page["folder"]

def namespace(org):
    return storage / hashlib.sha256(org.encode()).hexdigest()[:32]

def objects(org="org-first"):
    directory = namespace(org)
    return sorted(str(p.relative_to(directory)) for p in directory.rglob("*") if p.is_file()) if directory.exists() else []

def blobs(org="org-first"):
    """Blob directories in storage. Unlike object counts, they do not change when a blob is consolidated."""
    return {path.split("/")[0] for path in objects(org)}

def stored(directory, org="org-first"):
    path = namespace(org) / directory
    return sorted(p.name for p in path.iterdir() if p.is_file()) if path.exists() else []

def wait(predicate, what, seconds=120, interval=1.0):
    deadline = time.time() + seconds
    last = None
    while time.time() < deadline:
        last = predicate()
        if last:
            return last
        time.sleep(interval)
    raise AssertionError(f"timed out waiting for {what}: {last}")

def ready():
    deadline = time.time() + 150
    while time.time() < deadline:
        try:
            api("GET", "/usage")
            return
        except (URLError, ConnectionError, AssertionError, OSError):
            time.sleep(1)
    raise AssertionError("Files did not become ready")

PNG = base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==")

def setup():
    ready()
    assert children() == ([], {"id": None, "name": "My files", "path": [], "access": "owner", "shared": False})
    assert api("GET", "/usage") == {"used": 0, "reserved": 0, "quota": QUOTA}
    docs = api("POST", "/folders", dict(parent="root", name="Documents"), expected=201)
    assert docs["kind"] == "folder" and docs["revision"] == 1 and docs["preview"] is None
    assert api("POST", "/folders", dict(parent="root", name="documents"), expected=409)["code"] == "NAME_TAKEN"
    for bad in ("a/b", "..", ".", "", " ", "x\\y", "tab\tname", "x" * 256, f"a{chr(0x202e)}fdp.exe"):
        assert api("POST", "/folders", dict(parent="root", name=bad), expected=400)["code"] in ("INVALID_NAME", "INVALID_REQUEST"), bad
    nested = api("POST", "/folders", dict(parent=docs["id"], name="Reports"), expected=201)
    deep = api("POST", "/folders", dict(parent=nested["id"], name="2026"), expected=201)
    items, current = children(deep["id"])
    assert items == [] and [p["name"] for p in current["path"]] == ["Documents", "Reports", "2026"]
    api("GET", "/nodes", params=dict(parent=str(uuid4())), expected=404)
    api("GET", "/nodes", params=dict(parent="../etc"), expected=400)
    save_state(docs=docs["id"], reports=nested["id"], year=deep["id"])
    print("PASS folders with breadcrumbs; names reject separators, traversal segments, controls and case-insensitive duplicates")

def transfer():
    state = load_state()
    before = blobs()
    notes = upload("notes.txt", b"Synthetic notes about pineapples.\n", parent=state["docs"])
    assert notes["contentType"] == "text/plain" and notes["preview"] == "text" and notes["size"] == 34
    again = upload("Notes.TXT", b"second", parent=state["docs"])
    assert again["name"] == "Notes (1).TXT"
    image = upload("pixel.png", PNG)
    assert image["contentType"] == "image/png" and image["preview"] == "image"
    disguised = upload("photo.png", b"<html><script>alert(1)</script></html>")
    assert disguised["contentType"] == "text/html" and disguised["preview"] == "text"
    binary = upload("random.png", os.urandom(4096))
    assert binary["contentType"] == "application/octet-stream" and binary["preview"] is None
    empty = upload("empty.txt", b"")
    assert empty["size"] == 0 and download(empty["id"]) == b""
    print("PASS content type sniffed from bytes, never trusted from the name; previews only for canvas images and text")

    data = os.urandom(10 * 1024 * 1024 + 123)
    big = upload("archive.bin", data, parent=state["docs"])
    assert download(big["id"]) == data
    body, headers = api("GET", "/content", params=dict(id=big["id"]), headers={"Range": f"bytes={CHUNK - 100}-{CHUNK + 99}"}, binary=True, expected=206)
    assert body == data[CHUNK - 100:CHUNK + 100] and headers["Content-Range"] == f"bytes {CHUNK - 100}-{CHUNK + 99}/{len(data)}"
    api("GET", "/content", params=dict(id=big["id"]), headers={"Range": f"bytes={len(data)}-"}, expected=416)
    part = api("GET", "/content/chunk", params=dict(id=big["id"], seq=1))
    assert base64.b64decode(part["data"]) == data[CHUNK:2 * CHUNK] and part["chunks"] == 3 and part["size"] == len(data)
    api("GET", "/content/chunk", params=dict(id=big["id"], seq=3), expected=400)
    props = api("GET", "/node", params=dict(id=big["id"]))
    composite = hashlib.sha256(b"".join(hashlib.sha256(data[o:o + CHUNK]).digest() for o in range(0, len(data), CHUNK))).hexdigest()
    assert props["checksum"] == f"sha256-chunked-{CHUNK}:{composite}" and [p["name"] for p in props["path"]] == ["Documents"]
    assert len(blobs() - before) == 6, "one stored blob per non-empty file"
    save_state(big=big["id"], big_sha=sha(data), notes=notes["id"], image=image["id"])
    print("PASS 10 MiB file uploaded in verified chunks, streamed back identically with ranges and chunked reads, checksum recorded")

    begun = api("POST", "/uploads", dict(parent="root", name="interrupted.bin", size=2 * CHUNK), expected=201)
    chunk = os.urandom(CHUNK)
    params = dict(id=begun["id"], offset=0)
    assert api("PUT", "/upload", raw=chunk, params=dict(params, sha256=sha(b"other")), expected=422)["code"] == "CHECKSUM_MISMATCH"
    assert api("PUT", "/upload", raw=chunk, params=dict(id=begun["id"], offset=CHUNK, sha256=sha(chunk)), expected=409)["code"] == "OFFSET_MISMATCH"
    assert api("PUT", "/upload", raw=chunk[:100], params=dict(params, sha256=sha(chunk[:100])), expected=400)
    assert api("PUT", "/upload", raw=chunk, params=dict(params, sha256=sha(chunk)))["received"] == CHUNK
    assert api("PUT", "/upload", raw=chunk, params=dict(params, sha256=sha(chunk)), headers={"Content-Type": "application/json"})["received"] == CHUNK
    assert api("POST", "/upload/complete", params=dict(id=begun["id"]), expected=409)["code"] == "UPLOAD_INCOMPLETE"
    assert api("GET", "/upload", params=dict(id=begun["id"]))["received"] == CHUNK
    reserved = api("GET", "/usage")["reserved"]
    assert reserved == 2 * CHUNK
    with_partial = len(blobs())
    api("DELETE", "/upload", params=dict(id=begun["id"]))
    assert api("GET", "/usage")["reserved"] == 0
    api("GET", "/upload", params=dict(id=begun["id"]), expected=404)
    wait(lambda: len(blobs()) == with_partial - 1, "cancelled upload content removal", 90)
    print("PASS corrupted and out-of-order chunks refused, repeated chunks acknowledged once, cancellation releases quota and removes stored chunks")

def consolidation():
    """PRD 0047 R2: content is consolidated into one complete object per blob; reads stay verified and identical."""
    before = blobs()
    folder = api("POST", "/folders", dict(parent="root", name="Consolidated"), expected=201)
    data = os.urandom(3 * CHUNK + 777)
    node = upload("consolidate.bin", data, parent=folder["id"])
    single = upload("single.txt", b"one chunk of text", parent=folder["id"])
    dirs = blobs() - before
    assert len(dirs) == 2
    wait(lambda: all(stored(d) == ["object"] for d in dirs), "consolidation into complete objects", 60)
    print("PASS a four-chunk and a single-chunk file are each stored as one complete object; their chunk objects are gone")
    assert download(node["id"]) == data and download(single["id"]) == b"one chunk of text"
    for start, end in ((CHUNK - 10, CHUNK + 9), (2 * CHUNK - 1, 3 * CHUNK + 100), (0, 0), (len(data) - 5, len(data) - 1)):
        body, _ = api("GET", "/content", params=dict(id=node["id"]), headers={"Range": f"bytes={start}-{end}"}, binary=True, expected=206)
        assert body == data[start:end + 1], (start, end)
    for seq in range(4):
        part = api("GET", "/content/chunk", params=dict(id=node["id"], seq=seq))
        assert base64.b64decode(part["data"]) == data[seq * CHUNK:(seq + 1) * CHUNK] and part["chunks"] == 4
    with_copies = blobs()
    [copied] = api("POST", "/nodes/copy", dict(ids=[node["id"]], parent="root"))["copied"]
    [copy_dir] = blobs() - with_copies
    assert stored(copy_dir) == ["object"] and sha(download(copied)) == sha(data), "a consolidated copy is a server-side object copy"
    revised = os.urandom(CHUNK + 1)
    begun = api("POST", "/uploads", dict(parent="root", name="ignored", size=len(revised), replace=node["id"]), expected=201)
    for offset in range(0, len(revised), CHUNK):
        api("PUT", "/upload", raw=revised[offset:offset + CHUNK], params=dict(id=begun["id"], offset=offset, sha256=sha(revised[offset:offset + CHUNK])))
    api("POST", "/upload/complete", params=dict(id=begun["id"]), expected=201)
    assert download(node["id"]) == revised and api("GET", "/content", params=dict(id=node["id"], revision=1), binary=True)[0] == data
    # Folder archives read the same verified path; the later archives phase zips content consolidated by then
    # (a ZIP here would count against the member's three active archives).
    print("PASS full downloads, ranges across chunk boundaries, the chunk API, copies and revisions are identical after consolidation")
    target = namespace("org-first") / copy_dir / "object"
    content = bytearray(target.read_bytes())
    content[CHUNK + 5] ^= 0xFF
    target.write_bytes(bytes(content))
    assert api("GET", "/content/chunk", params=dict(id=copied, seq=1), expected=502)["code"] == "CONTENT_CORRUPT"
    assert base64.b64decode(api("GET", "/content/chunk", params=dict(id=copied, seq=0))["data"]) == data[:CHUNK]
    print("PASS one altered byte in a consolidated object fails the integrity check of its chunk only")
    api("POST", "/nodes/trash", dict(ids=[copied, folder["id"]]))
    api("POST", "/nodes/delete", dict(ids=[copied, folder["id"]]))
    wait(lambda: not stored(copy_dir) and not any(stored(d) for d in dirs), "removal of deleted files' complete objects", 120)
    print("PASS deleting consolidated files permanently removes their objects")

def overlap():
    """Two instances consolidate and delete on one database and storage: no content that is still used is removed."""
    ready()
    for turn in range(3):
        before = blobs()
        names = [f"overlap-{turn}-{number}" for number in range(300)]
        with concurrent.futures.ThreadPoolExecutor(8) as pool:
            nodes = dict(zip(names, pool.map(lambda name: upload(name, name.encode())["id"], names)))
        gone = [nodes.pop(name) for name in names[::10]]
        for start in range(0, len(gone), 10):
            api("POST", "/nodes/trash", dict(ids=gone[start:start + 10]))
            api("POST", "/nodes/delete", dict(ids=gone[start:start + 10]))
        done = lambda: len(blobs() - before) == len(nodes) and all(stored(blob) == ["object"] for blob in blobs() - before)
        deadline = time.time() + 150
        while not done() and time.time() < deadline:
            time.sleep(1)
        # A late deletion by the slower instance.
        time.sleep(3)
        with concurrent.futures.ThreadPoolExecutor(8) as pool:
            lost = [name for name, right in pool.map(lambda item: (item[0], _reads(*item)), nodes.items()) if not right]
        assert not lost, f"{len(lost)} of {len(nodes)} files lost their content: {lost[:5]}"
        assert done(), "not every file was consolidated, or deleted content is left"
    print("PASS two instances consolidate 900 single-chunk files and delete some: every remaining file is complete, and nothing else is left")

def unclaimed():
    """Files whose record names a complete object while storage holds only the chunk, as after an inconsistent restore."""
    ready()
    before = blobs()
    nodes = {f"unclaimed-{number}": upload(f"unclaimed-{number}", f"unclaimed-{number}".encode())["id"] for number in range(8)}
    wait(lambda: all(stored(blob) == ["object"] for blob in blobs() - before), "consolidation", 60)
    # The record is updated right after the chunk is removed.
    time.sleep(2)
    for blob in blobs() - before:
        path = namespace("org-first") / blob
        (path / "object").rename(path / f"{0:08}")
    save_state(unclaimed=nodes)

def kept():
    nodes = load_state()["unclaimed"]
    time.sleep(3)
    lost = [name for name, node in nodes.items() if not _reads(name, node)]
    assert not lost, f"{len(lost)} of {len(nodes)} files lost their only copy: {lost}"
    print("PASS two instances find the same object missing, one after losing its claim: the chunks, the only copy, stay")

def _reads(name, node):
    try:
        return download(node) == name.encode()
    except (AssertionError, OSError, http.client.HTTPException):
        return False

def mismatched():
    """Backups that hold the database from before a consolidation and the storage from after it (early), or the reverse (late)."""
    ready()
    contents = {}
    for when in ("early", "late", "late-unread"):
        for name, data in (("large", os.urandom(2 * CHUNK + 777)), ("small", b"one chunk of text")):
            before = blobs()
            node = upload(f"{when}-{name}.bin", data)
            [directory] = blobs() - before
            (root / f"{when}-{name}").write_bytes(data)
            contents[f"{when}-{name}"] = dict(id=node["id"], blob=directory)
    wait(lambda: all(stored(c["blob"]) == ["object"] for c in contents.values()), "consolidation into complete objects", 60)
    for name, content in contents.items():
        if name.startswith("late"):
            path = namespace("org-first") / content["blob"]
            data = (root / name).read_bytes()
            for seq, offset in enumerate(range(0, len(data), CHUNK)):
                (path / f"{seq:08}").write_bytes(data[offset:offset + CHUNK])
            (path / "object").unlink()
    save_state(contents=contents)

def _identical(contents):
    for name, content in contents.items():
        assert download(content["id"]) == (root / name).read_bytes(), name

def rescued():
    contents = load_state()["contents"]
    unread = {name: contents.pop(name) for name in list(contents) if name.startswith("late-unread")}
    save_state(contents=contents, unread=unread)
    ids = [content["id"] for content in unread.values()]
    api("POST", "/nodes/trash", dict(ids=ids))
    api("POST", "/nodes/delete", dict(ids=ids))
    _identical(contents)
    for when in ("early", "late"):
        node, data = contents[f"{when}-large"]["id"], (root / f"{when}-large").read_bytes()
        body, _ = api("GET", "/content", params=dict(id=node), headers={"Range": f"bytes={CHUNK - 10}-{CHUNK + 9}"}, binary=True, expected=206)
        assert body == data[CHUNK - 10:CHUNK + 10], when
        assert base64.b64decode(api("GET", "/content/chunk", params=dict(id=node, seq=2))["data"]) == data[2 * CHUNK:], when
    print("PASS content that is not where the restored database expects it is read from the other place, in both directions")
    for name, content in contents.items():
        [copied] = api("POST", "/nodes/copy", dict(ids=[content["id"]], parent="root"))["copied"]
        assert download(copied) == (root / name).read_bytes(), name
    print("PASS such content is copied")
    for when, stored_name, position in (("early", "object", CHUNK + 5), ("late", "00000001", 5)):
        content = contents[f"{when}-large"]
        path = namespace("org-first") / content["blob"] / stored_name
        data = bytearray(path.read_bytes())
        data[position] ^= 0xFF
        path.write_bytes(bytes(data))
        assert api("GET", "/content/chunk", params=dict(id=content["id"], seq=1), expected=502)["code"] == "CONTENT_CORRUPT", when
        data[position] ^= 0xFF
        path.write_bytes(bytes(data))
    print("PASS one altered byte there still fails the integrity check")

def healed():
    contents = load_state()["contents"]
    wait(lambda: all(stored(c["blob"]) == ["object"] for c in contents.values()), "consolidation of rescued content", 60)
    _identical(contents)
    print("PASS rescued content is consolidated again; chunks that are the only copy are not deleted as leftovers")
    unread = load_state()["unread"]
    wait(lambda: not any(stored(c["blob"]) for c in unread.values()), "removal of deleted content", 120)
    print("PASS permanent deletion removes chunks that the restored record does not name")
    lost = contents["early-small"]
    (namespace("org-first") / lost["blob"] / "object").unlink()
    assert api("GET", "/content/chunk", params=dict(id=lost["id"], seq=0), expected=503)["code"] == "STORAGE_UNAVAILABLE"
    print("PASS content that is in neither place is still reported as unavailable")

def structure():
    state = load_state()
    docs, reports, year, big = state["docs"], state["reports"], state["year"], state["big"]
    node = api("GET", "/node", params=dict(id=big))
    moved = api("PUT", "/node", dict(parent=reports), params=dict(id=big), headers={"If-Match": f'"{node["revision"]}"'})
    assert moved["parent"] == reports
    assert api("PUT", "/node", dict(name="stale.bin"), params=dict(id=big), headers={"If-Match": f'"{node["revision"]}"'}, expected=412)["code"] == "STALE_REVISION"
    api("PUT", "/node", dict(name="x"), params=dict(id=big), expected=428)
    folder = api("GET", "/node", params=dict(id=docs))
    assert api("PUT", "/node", dict(parent=year), params=dict(id=docs), headers={"If-Match": f'"{folder["revision"]}"'}, expected=400)["code"] == "INVALID_MOVE"
    assert api("POST", "/nodes/move", dict(ids=[docs], parent=docs), expected=400)["code"] == "INVALID_MOVE"
    renamed = api("PUT", "/node", dict(name="Archive.bin"), params=dict(id=big), headers={"If-Match": f'"{moved["revision"]}"'})
    assert renamed["name"] == "Archive.bin"
    clash = upload("Archive.bin", b"clash", parent=docs)
    assert api("POST", "/nodes/move", dict(ids=[clash["id"], state["notes"]], parent=reports), expected=409)["code"] == "NAME_TAKEN"
    assert children(docs)[0] and any(i["id"] == state["notes"] for i in children(docs)[0])
    print("PASS rename and move with optimistic revisions; cycles refused; a conflicting bulk move changes nothing")

    before = len(blobs())
    copied = api("POST", "/nodes/copy", dict(ids=[docs], parent="root"))["copied"]
    [copy] = [i for i in children()[0] if i["id"] in copied]
    assert copy["name"] == "Documents (1)"
    copy_reports = next(i for i in children(copy["id"])[0] if i["name"] == "Reports")
    copy_big = next(i for i in children(copy_reports["id"])[0] if i["name"] == "Archive.bin")
    assert sha(download(copy_big["id"])) == state["big_sha"] and copy_big["id"] != big
    assert len(blobs()) - before == 4
    assert api("POST", "/nodes/copy", dict(ids=[docs], parent=year), expected=400)["code"] == "INVALID_MOVE"
    print("PASS recursive copy duplicates content inside the organization namespace and numbers the new name")

    usage_before = api("GET", "/usage")["used"]
    api("POST", "/nodes/trash", dict(ids=[copy["id"]]))
    assert copy["id"] not in [i["id"] for i in children()[0]]
    assert all(i["id"] != copy_big["id"] for i in api("GET", "/search", params=dict(q="archive"))["items"])
    trash = api("GET", "/trash")
    assert [i["id"] for i in trash["items"]] == [copy["id"]] and trash["retentionDays"] == 30
    api("GET", "/content", params=dict(id=copy_big["id"]), expected=404)
    restored = api("POST", "/nodes/restore", dict(ids=[copy["id"]]))["restored"]
    assert restored[0]["parent"] is None and sha(download(copy_big["id"])) == state["big_sha"]
    api("POST", "/nodes/delete", dict(ids=[copy["id"]]), expected=409)
    api("POST", "/nodes/trash", dict(ids=[copy_reports["id"]]))
    api("POST", "/nodes/trash", dict(ids=[copy["id"]]))
    # The inner folder's original location is trashed, so it restores to My files.
    inner = api("POST", "/nodes/restore", dict(ids=[copy_reports["id"]]))["restored"][0]
    assert inner["parent"] is None and inner["name"] == "Reports"
    api("POST", "/nodes/trash", dict(ids=[copy_reports["id"]]))
    with_copy = len(blobs())
    assert api("POST", "/trash/empty")["deleted"] == 2
    assert api("GET", "/trash")["items"] == []
    wait(lambda: len(blobs()) == with_copy - 4, "permanent deletion of stored content", 120)
    assert api("GET", "/usage")["used"] < usage_before
    print("PASS trash hides whole subtrees from listing, search and download; restore returns to the folder or My files; deleting forever removes stored content and frees quota")

    api("PUT", "/favorite", params=dict(id=state["notes"]))
    api("PUT", "/favorite", params=dict(id=reports))
    assert [i["name"] for i in api("GET", "/favorites")["items"]] == ["Reports", "notes.txt"]
    assert all(i["favorite"] for i in api("GET", "/favorites")["items"])
    api("DELETE", "/favorite", params=dict(id=reports))
    assert [i["name"] for i in api("GET", "/favorites")["items"]] == ["notes.txt"]
    download(state["notes"])
    assert api("GET", "/recent")["items"][0]["id"] == state["notes"]
    assert api("GET", "/recent")["items"][0]["kind"] == "file"
    hits = api("GET", "/search", params=dict(q="ARCHIVE"))["items"]
    assert {(h["name"], h["location"]) for h in hits} == {("Archive.bin", "Reports"), ("Archive.bin", "Documents")}
    assert api("GET", "/search", params=dict(q="%"))["items"] == []
    upload("100%_done.txt", b"x")
    assert [h["name"] for h in api("GET", "/search", params=dict(q="%_"))["items"]] == ["100%_done.txt"]
    print("PASS favorites, recent files and case-insensitive name search with literal wildcards")

    for name in ("b-small", "a-large", "c-mid"):
        upload(name, os.urandom({"b-small": 10, "a-large": 3000, "c-mid": 200}[name]), parent=year)
    api("POST", "/folders", dict(parent=year, name="z-folder"), expected=201)
    by_name = [i["name"] for i in children(year, sort="name")[0]]
    assert by_name == ["z-folder", "a-large", "b-small", "c-mid"], by_name
    by_size = [i["name"] for i in children(year, sort="size", order="desc")[0]]
    assert by_size == ["z-folder", "a-large", "c-mid", "b-small"], by_size
    paged = children(year, sort="modified", order="desc", limit=1)[0]
    assert [i["name"] for i in paged] == ["z-folder", "c-mid", "a-large", "b-small"], paged
    api("GET", "/nodes", params=dict(parent=year, sort="owner"), expected=400)
    print("PASS sorting by name, size and modified with folders first and stable keyset pagination")

def isolation():
    state = load_state()
    peer = dict(who=other)
    elsewhere = dict(org="org-second")
    for who in (peer, elsewhere):
        api("GET", "/node", params=dict(id=state["big"]), expected=404, **who)
        api("GET", "/nodes", params=dict(parent=state["docs"]), expected=404, **who)
        api("GET", "/content", params=dict(id=state["big"]), expected=404, **who)
        api("GET", "/content/chunk", params=dict(id=state["big"], seq=0), expected=404, **who)
        api("POST", "/nodes/trash", dict(ids=[state["big"]]), expected=404, **who)
        api("POST", "/nodes/copy", dict(ids=[state["big"]], parent="root"), expected=404, **who)
        api("POST", "/nodes/move", dict(ids=[state["big"]], parent="root"), expected=404, **who)
        api("POST", "/folders", dict(parent=state["docs"], name="intrusion"), expected=404, **who)
        api("POST", "/uploads", dict(parent=state["docs"], name="intrusion", size=1), expected=404, **who)
        api("PUT", "/favorite", params=dict(id=state["big"]), expected=404, **who)
        assert children(**who)[0] == [] or all(i["name"] != "Documents" for i in children(**who)[0])
        assert api("GET", "/search", params=dict(q="archive"), **who)["items"] == []
    begun = api("POST", "/uploads", dict(parent="root", name="mine.bin", size=10), expected=201)
    api("GET", "/upload", params=dict(id=begun["id"]), expected=404, **peer)
    api("PUT", "/upload", raw=b"0123456789", params=dict(id=begun["id"], offset=0, sha256=sha(b"0123456789")), expected=404, **peer)
    api("DELETE", "/upload", params=dict(id=begun["id"]), expected=404, **peer)
    api("DELETE", "/upload", params=dict(id=begun["id"]))
    upload("second-org.txt", b"another organization", **elsewhere)
    assert namespace("org-second").exists() and namespace("org-second") != namespace("org-first")
    assert objects("org-second") and not set(objects("org-second")) & set(objects("org-first"))
    api("GET", "/usage", auth=False, expected=401)
    api("GET", "/usage", org="org-third", expected=403)
    print("PASS other members and organizations cannot read, list, change or upload into a member's files; storage namespaces are organization-scoped")

def quota():
    usage = api("GET", "/usage")
    room = QUOTA - usage["used"]
    assert api("POST", "/uploads", dict(parent="root", name="huge.bin", size=room + 1), expected=507)["code"] == "QUOTA_EXCEEDED"
    first = api("POST", "/uploads", dict(parent="root", name="half.bin", size=room // 2 + 1), expected=201)
    assert api("POST", "/uploads", dict(parent="root", name="half2.bin", size=room // 2 + 1), expected=507)["code"] == "QUOTA_EXCEEDED"
    assert api("GET", "/usage")["reserved"] == room // 2 + 1
    assert api("POST", "/nodes/copy", dict(ids=[load_state()["docs"]], parent="root"), expected=(200, 507))
    api("DELETE", "/upload", params=dict(id=first["id"]))
    assert api("GET", "/usage")["reserved"] == 0
    other_usage = api("GET", "/usage", who=other)
    assert other_usage["used"] == 0 and other_usage["quota"] == QUOTA
    api("POST", "/uploads", dict(parent="root", name="too-big", size=(1 << 40) + 1), expected=413)
    print("PASS per-member quota counts stored content and active reservations; oversize uploads refused")

def interrupted():
    data = os.urandom(3 * CHUNK - 5)
    begun = api("POST", "/uploads", dict(parent="root", name="resumable.bin", size=len(data)), expected=201)
    api("PUT", "/upload", raw=data[:CHUNK], params=dict(id=begun["id"], offset=0, sha256=sha(data[:CHUNK])))
    (root / "resumable.bin").write_bytes(data)
    stray = namespace("org-first") / uuid4().hex / "00000000"
    stray.parent.mkdir(parents=True)
    stray.write_bytes(b"unreferenced")
    old = time.time() - 3 * 86400
    os.utime(stray, (old, old))
    save_state(resumable=begun["id"], stray=str(stray))
    print("PASS an upload was interrupted after its first chunk and an unreferenced object was planted")

def resumed():
    ready()
    state = load_state()
    data = (root / "resumable.bin").read_bytes()
    [pending] = [u for u in api("GET", "/uploads")["items"] if u["id"] == state["resumable"]]
    assert pending["received"] == CHUNK and pending["name"] == "resumable.bin"
    for offset in range(pending["received"], len(data), CHUNK):
        api("PUT", "/upload", raw=data[offset:offset + CHUNK], params=dict(id=pending["id"], offset=offset, sha256=sha(data[offset:offset + CHUNK])))
    done = api("POST", "/upload/complete", params=dict(id=pending["id"]), expected=201)
    assert download(done["id"]) == data
    assert api("GET", "/upload", params=dict(id=pending["id"]))["completed"]["id"] == done["id"]
    assert api("POST", "/upload/complete", params=dict(id=pending["id"]), expected=201)["id"] == done["id"]
    print("PASS an upload completion receipt resolves the same file without a second revision")
    wait(lambda: not Path(state["stray"]).exists(), "orphaned object reconciliation", 120)
    print("PASS after a Files restart the interrupted upload resumed from the stored offset with identical content; the unreferenced object was reconciled away")

def expiring():
    data = os.urandom(CHUNK + 10)
    begun = api("POST", "/uploads", dict(parent="root", name="abandoned.bin", size=len(data)), expected=201)
    api("PUT", "/upload", raw=data[:CHUNK], params=dict(id=begun["id"], offset=0, sha256=sha(data[:CHUNK])))
    save_state(abandoned=begun["id"], abandoned_blobs=len(blobs()))
    assert api("GET", "/usage")["reserved"] == len(data)

def expired():
    state = load_state()
    wait(lambda: api("GET", "/usage")["reserved"] == 0 and len(blobs()) == state["abandoned_blobs"] - 1, "expired upload cleanup", 120)
    api("GET", "/upload", params=dict(id=state["abandoned"]), expected=404)
    print("PASS an expired upload released its reservation and its stored chunks were removed")

def timed(fn):
    start = time.perf_counter()
    result = fn()
    return result, time.perf_counter() - start

def performance():
    data = os.urandom(256 * 1024 * 1024)
    before = blobs()
    node, up = timed(lambda: upload("large-256mib.bin", data))
    [large] = blobs() - before
    got, down = timed(lambda: download(node["id"]))
    assert sha(got) == sha(data)
    print("PASS 256 MiB file uploaded and streamed back with an identical SHA-256")
    del got
    wait(lambda: stored(large) == ["object"], "consolidation of the 256 MiB file", 300, 2)
    assert sha(download(node["id"])) == sha(data)
    print("PASS the 256 MiB file was consolidated into one object and reads back with an identical SHA-256")
    print("MEASURE " + json.dumps({"upload_256mib_seconds": round(up, 2), "upload_mib_per_s": round(256 / up, 1),
                                    "download_256mib_seconds": round(down, 2), "download_mib_per_s": round(256 / down, 1)}))
    del data
    payloads = [os.urandom(32 * 1024 * 1024) for _ in range(4)]
    def one(i):
        n = upload(f"parallel-{i}.bin", payloads[i])
        return sha(download(n["id"])) == sha(payloads[i])
    (results, parallel) = timed(lambda: list(concurrent.futures.ThreadPoolExecutor(4).map(one, range(4))))
    assert all(results)
    print("PASS four concurrent 32 MiB transfers completed with identical content")
    print("MEASURE " + json.dumps({"concurrent_4x32mib_round_trip_seconds": round(parallel, 2)}))
    del payloads
    big = api("POST", "/folders", dict(parent="root", name="Large folder"), expected=201)
    def make(i):
        api("POST", "/folders", dict(parent=big["id"], name=f"item-{i:05d}"), expected=201)
    _, created = timed(lambda: list(concurrent.futures.ThreadPoolExecutor(8).map(make, range(5000))))
    pages = []
    after = None
    while True:
        page, seconds = timed(lambda: api("GET", "/nodes", params=dict(parent=big["id"], limit=500, **({"after": after} if after else {}))))
        pages.append(seconds)
        after = page["nextCursor"]
        if not after:
            break
    total, listing = timed(lambda: children(big["id"], limit=500)[0])
    assert len(total) == 5000 and [i["name"] for i in total] == sorted(i["name"] for i in total)
    searches = [timed(lambda: api("GET", "/search", params=dict(q=f"item-0{i}")))[1] for i in range(20)]
    print("PASS a 5,000-item folder lists completely and in order through keyset pages; search answers across it")
    print("MEASURE " + json.dumps({"create_5000_folders_seconds": round(created, 1), "list_page_500_p50_ms": round(statistics.median(pages) * 1000, 1),
        "list_page_500_max_ms": round(max(pages) * 1000, 1), "list_all_5000_seconds": round(listing, 2),
        "search_p50_ms": round(statistics.median(searches) * 1000, 1), "search_max_ms": round(max(searches) * 1000, 1)}))

def outage():
    state = load_state()
    assert children()[0]
    failed = api("GET", "/content/chunk", params=dict(id=state["notes"], seq=0), expected=503)
    assert failed["code"] == "STORAGE_UNAVAILABLE"
    print("PASS with storage unreachable, folders stay browsable and transfers fail with a clear storage error")

def recovered():
    state = load_state()
    wait(lambda: (lambda r: r)(_quiet_download(state["big"])), "storage recovery", 120)
    assert sha(download(state["big"])) == state["big_sha"]
    print("PASS transfers resume after storage recovers")

def _quiet_download(node):
    try:
        return download(node)
    except AssertionError:
        return None

def withdrawn():
    api("GET", "/usage", expected=403)
    api("GET", "/nodes", expected=403)
    api("GET", "/usage", who=other)
    print("PASS withdrawn permission denies the next request while other members keep access")

def sharing():
    state = load_state()
    docs, reports, year, big = state["docs"], state["reports"], state["year"], state["big"]
    peer = dict(who=other)
    api("GET", "/shares", params=dict(id=docs), expected=404, **peer)
    api("POST", "/shares", dict(granteeId=other, role="viewer"), params=dict(id=docs), expected=404, **peer)
    assert api("POST", "/shares", dict(granteeId=alice, role="viewer"), params=dict(id=docs), expected=400)
    api("POST", "/shares", dict(granteeId=other, role="owner"), params=dict(id=docs), expected=400)
    granted = api("POST", "/shares", dict(granteeId=other, role="viewer"), params=dict(id=docs))
    assert [(g["actorId"], g["role"]) for g in granted["people"]] == [(other, "viewer")]
    assert next(i for i in children()[0] if i["id"] == docs)["shared"] is True
    shared = api("GET", "/shared", **peer)["items"]
    assert [(i["name"], i["access"], i["shared"]) for i in shared] == [("Documents", "viewer", False)], shared
    inside, folder = children(docs, **peer)
    assert folder["access"] == "viewer" and folder["shared"] is True and [p["name"] for p in folder["path"]] == ["Documents"]
    assert all(i["access"] == "viewer" for i in inside)
    _, deep = children(year, **peer)
    assert [p["name"] for p in deep["path"]] == ["Documents", "Reports", "2026"]
    assert sha(download(big, **peer)) == state["big_sha"]
    print("PASS a folder shared with a viewer appears in Shared with me; everything inside is readable through inherited access")

    denied = "PERMISSION_DENIED"
    assert api("POST", "/folders", dict(parent=docs, name="viewer folder"), expected=403, **peer)["code"] == denied
    assert api("POST", "/uploads", dict(parent=docs, name="viewer.txt", size=1), expected=403, **peer)["code"] == denied
    node = api("GET", "/node", params=dict(id=state["notes"]), **peer)
    assert node["access"] == "viewer" and node["inShared"] is True
    assert api("PUT", "/node", dict(name="x.txt"), params=dict(id=state["notes"]), headers={"If-Match": f'"{node["revision"]}"'}, expected=403, **peer)["code"] == denied
    assert api("POST", "/nodes/trash", dict(ids=[state["notes"]]), expected=403, **peer)["code"] == denied
    assert api("POST", "/uploads", dict(parent="root", name="v", size=1, replace=state["notes"]), expected=403, **peer)["code"] == denied
    before = api("GET", "/usage")["used"]
    copied = api("POST", "/nodes/copy", dict(ids=[big], parent="root"), **peer)["copied"]
    assert api("GET", "/usage", **peer)["used"] >= 10 * 1024 * 1024 and api("GET", "/usage")["used"] == before
    assert sha(download(copied[0], **peer)) == state["big_sha"]
    api("POST", "/nodes/trash", dict(ids=copied), **peer)
    api("POST", "/trash/empty", **peer)
    print("PASS viewers cannot create, upload, rename, revise or trash; copying into their own files charges their own quota")

    api("POST", "/shares", dict(granteeId=other, role="editor"), params=dict(id=docs))
    made = api("POST", "/folders", dict(parent=docs, name="From editor"), expected=201, **peer)
    assert made["access"] == "editor"
    alice_before = api("GET", "/usage")["used"]
    contributed = upload("editor.txt", b"written by an editor", parent=docs, **peer)
    assert api("GET", "/usage")["used"] == alice_before + 20, "content added by an editor counts against the owner"
    assert any(i["id"] == contributed["id"] for i in children(docs)[0])
    renamed = api("PUT", "/node", dict(name="editor-notes.txt"), params=dict(id=contributed["id"]),
                  headers={"If-Match": f'"{contributed["revision"]}"'}, **peer)
    api("POST", "/nodes/move", dict(ids=[contributed["id"]], parent=made["id"]), **peer)
    assert api("POST", "/nodes/move", dict(ids=[contributed["id"]], parent="root"), expected=400, **peer)["code"] == "CROSS_OWNER_MOVE"
    assert api("POST", "/nodes/trash", dict(ids=[docs]), expected=403, **peer)["code"] == denied
    api("POST", "/nodes/trash", dict(ids=[contributed["id"]]), **peer)
    assert [i["id"] for i in api("GET", "/trash")["items"]] == [renamed["id"]]
    assert api("GET", "/trash", **peer)["items"] == []
    api("POST", "/nodes/restore", dict(ids=[contributed["id"]]))
    api("PUT", "/favorite", params=dict(id=docs), **peer)
    assert [i["name"] for i in api("GET", "/favorites", **peer)["items"]] == ["Documents"]
    print("PASS editors add, rename and move inside the shared folder (owner charged); they cannot move items out or trash the shared folder; their deletions go to the owner's trash")

    api("DELETE", "/shares", params=dict(id=docs, actor=other))
    api("GET", "/node", params=dict(id=docs), expected=404, **peer)
    api("GET", "/content", params=dict(id=big), expected=404, **peer)
    api("POST", "/folders", dict(parent=docs, name="after withdrawal"), expected=404, **peer)
    assert api("GET", "/shared", **peer)["items"] == [] and api("GET", "/favorites", **peer)["items"] == []
    assert api("GET", "/recent", **peer)["items"] == []
    save_state(editor_folder=made["id"], editor_file=contributed["id"])
    print("PASS withdrawing a share denies the very next request and removes the items from Shared with me, Favorites and Recent")

def groups():
    state = load_state()
    member = dict(who=carol)
    # The recipient directory refuses a group that is not admitted for Files before Files' own admission check.
    assert api("POST", "/shares", dict(groupId="other-team", role="viewer"), params=dict(id=state["reports"]), expected=403)["code"] == "ACCESS_DENIED"
    api("POST", "/shares", dict(groupId="files-team", role="editor"), params=dict(id=state["reports"]))
    assert [g["groupId"] for g in api("GET", "/shares", params=dict(id=state["reports"]))["groups"]] == ["files-team"]
    assert [(i["name"], i["access"]) for i in api("GET", "/shared", **member)["items"]] == [("Reports", "editor")]
    upload("group.txt", b"from a group member", parent=state["reports"], **member)
    api("GET", "/node", params=dict(id=state["reports"]), expected=404, who=other)
    print("PASS an admitted group grant gives current members inherited editor access; unadmitted groups are refused")

def groups_withdrawn():
    state = load_state()
    member = dict(who=carol)
    api("GET", "/node", params=dict(id=state["reports"]), expected=404, **member)
    assert api("GET", "/shared", **member)["items"] == []
    api("DELETE", "/shares", params=dict(id=state["reports"], group="files-team"))
    print("PASS leaving the group withdrew group-derived access on the next request")

def revisions():
    state = load_state()
    notes = state["notes"]
    first = download(notes)
    before = blobs()
    begun = api("POST", "/uploads", dict(parent="root", name="ignored", size=13, replace=notes), expected=201)
    api("PUT", "/upload", raw=b"second edition", params=dict(id=begun["id"], offset=0, sha256=sha(b"second edition")), expected=400)
    api("PUT", "/upload", raw=b"second editio", params=dict(id=begun["id"], offset=0, sha256=sha(b"second editio")))
    revised = api("POST", "/upload/complete", params=dict(id=begun["id"]), expected=201)
    assert revised["id"] == notes and revised["name"] == "notes.txt" and revised["size"] == 13
    second_blob, = blobs() - before
    history = api("GET", "/revisions", params=dict(id=notes))["items"]
    assert [(r["number"], r["current"]) for r in history] == [(2, True), (1, False)] and all(r["byMe"] for r in history)
    assert download(notes) == b"second editio"
    assert api("GET", "/content", params=dict(id=notes, revision=1), binary=True)[0] == first
    assert base64.b64decode(api("GET", "/content/chunk", params=dict(id=notes, seq=0, revision=1))["data"]) == first
    api("GET", "/content", params=dict(id=notes, revision=9), expected=404)
    used = api("GET", "/usage")["used"]
    stale = api("POST", "/revision/restore", params=dict(id=notes, number=1), headers={"If-Match": '"1"'}, expected=412)
    assert stale["code"] == "STALE_REVISION"
    restored = api("POST", "/revision/restore", params=dict(id=notes, number=1), headers={"If-Match": f'"{revised["revision"]}"'})
    assert restored["size"] == len(first) and download(notes) == first
    assert [r["number"] for r in api("GET", "/revisions", params=dict(id=notes))["items"]] == [3, 2, 1]
    assert api("GET", "/usage")["used"] == used, "restoring reuses stored content"
    api("POST", "/shares", dict(granteeId=other, role="viewer"), params=dict(id=notes))
    assert len(api("GET", "/revisions", params=dict(id=notes), who=other)["items"]) == 3
    api("POST", "/revision/restore", params=dict(id=notes, number=2), headers={"If-Match": f'"{restored["revision"]}"'}, expected=403, who=other)
    api("DELETE", "/shares", params=dict(id=notes, actor=other))
    save_state(notes_first=base64.b64encode(first).decode(), notes_second_blob=second_blob)
    print("PASS new versions upload resumably as revisions; earlier revisions download and restore without new storage; viewers cannot restore")

def personal_retention():
    """Both editors, initial writers and replay use the same scoped revision."""
    path = "/settings/personal"
    effective = "/settings/effective"
    trash, count, age = ["org.fuzzypeanut.files." + field for field in ("trash-days", "keep-revisions", "revision-days")]
    empty = dict(revision=0, values={})
    assert api("GET", path) == empty
    initial = api("GET", effective)
    quota_id = "org.fuzzypeanut.files.default-quota"
    used = "org.fuzzypeanut.files.storage-used"
    def resolved(value, source=None):
        return dict(value=value, min=None, minSource=None, max=None, maxSource=None, valueSource=source)
    measurement = dict(source="personal", value=api("GET", "/usage")["used"])
    assert initial == {"values": {trash: resolved(30), count: resolved(25), age: None,
                                  quota_id: resolved(QUOTA), used: measurement}}
    for endpoint in (path, effective):
        api("GET", endpoint, auth=False, expected=401)
        api("GET", endpoint, admin=True, expected=403)
    def change(rev, values):
        return dict(requestId=str(uuid4()), revision=rev, values=values)
    for bad in ({}, {"unknown": 5}, {trash: 366}, {count: 101}, {age: 3651}, {age: -1},
                {trash: 0}, {count: 0}, {age: 0}, {trash: 12.5}, {count: False}, {age: "60"},
                {age: {"max": 7}}, {count: 6, trash: -10}):
        api("PUT", path, change(0, bad), expected=400)
    for value in (None, 0, 42):
        api("PUT", path, change(0, {trash: 17, used: value}), expected=400)
        assert api("GET", path) == empty
    print("PASS direct writes and clears of measured usage reject a mixed personal change atomically")
    first = change(0, {trash: 30, age: 60})
    # Decoded keys must also be unique when the first occurrence resets a choice.
    duplicate = json.dumps(first).replace('"values": {', '"values": {"' + trash + '": null,')
    api("PUT", path, raw=duplicate.encode(), headers={"Content-Type": "application/json"}, expected=400)
    _, headers = api("GET", "/settings", binary=True)
    assert headers["ETag"] == '"0"'
    for invalid in (dict(first, revision=-1), dict(first, revision=9007199254740992), dict(first, requestId="bad"),
                    dict(first, requestId="A0261A49-E566-4B5B-8735-56F1B298644F"), dict(first, actor=other),
                    dict(first, organization="org-second")):
        api("PUT", path, invalid, expected=400)
    api("PUT", path, first, admin=True, expected=403)
    assert api("GET", path) == empty
    original = dict(revision=1, values=first["values"])
    with concurrent.futures.ThreadPoolExecutor(2) as pool:
        assert list(pool.map(lambda _: api("PUT", path, first), range(2))) == [original, original]
    assert api("GET", "/settings") == dict(trashDays=30, keepRevisions=25, revisionDays=60)
    applied = api("GET", effective)
    assert applied["values"] == {trash: resolved(30, "personal"), count: resolved(25),
                                 age: resolved(60, "personal"), quota_id: resolved(QUOTA), used: measurement}
    reused = api("PUT", path, dict(first, values={count: 9}), expected=409)
    assert reused == {"code": "REQUEST_ID_REUSED"}
    for scope in (dict(who=other), dict(org="org-second")):
        assert api("GET", path, **scope) == empty
        own = dict(first, values={count: 16})
        assert api("PUT", path, own, **scope) == dict(revision=1, values=own["values"])
    assert api("GET", path) == original
    print("PASS personal retention validates scope and fields, isolates the same request ID and commits concurrent retries once")

    form = dict(trashDays=48, keepRevisions=9, revisionDays=123)
    for invalid in ('*', '1', '"01"', 'W/"1"', '"1","2"', '"-1"'):
        api("PUT", "/settings", form, headers={"If-Match": invalid}, expected=400)
    assert api("PUT", "/settings", form, headers={"If-Match": headers["ETag"]}, expected=412)["code"] == "STALE_REVISION"
    _, headers = api("GET", "/settings", binary=True)
    assert headers["ETag"] == '"1"'
    result, updated = api("PUT", "/settings", form, headers={"If-Match": headers["ETag"]}, binary=True)
    assert json.loads(result) == form and updated["ETag"] == '"2"'
    assert api("GET", path) == dict(revision=2, values={trash: 48, count: 9, age: 123})
    stale = api("PUT", path, change(1, {trash: 1}), expected=409)
    assert stale == {"code": "STALE_REVISION"}
    assert api("PUT", path, first) == original
    assert api("GET", "/settings") == form
    # Losing the race against another request cannot replace the whole form.
    with concurrent.futures.ThreadPoolExecutor(2) as pool:
        answers = list(pool.map(lambda value: api("PUT", path, change(2, {count: value}), expected=(200,409)), (7,8)))
    assert answers.count({"code": "STALE_REVISION"}) == 1
    saved = next(answer for answer in answers if "values" in answer)
    assert saved["revision"] == 3 and saved["values"][count] in (7,8)
    assert saved["values"] == {trash: 48, count: saved["values"][count], age: 123}
    assert api("PUT", path, change(3, {trash: None, age: None})) == dict(revision=4, values={count: saved["values"][count]})
    reset = change(4, {count: None})
    cleared = api("PUT", path, reset)
    assert cleared == dict(revision=5, values={})
    write("settings-answers.json", dict(Snapshot=[empty, original, saved, cleared], Effective=[initial, applied],
                                        Write=[first, reset], Conflict=[reused, stale]))
    assert api("GET", "/settings") == dict(trashDays=30, keepRevisions=25, revisionDays=None)
    write("personal-replay.json", first)
    # Both clients start at revision zero. Either may win but they cannot both save.
    with concurrent.futures.ThreadPoolExecutor(2) as pool:
        legacy = pool.submit(api, "PUT", "/settings", form, who=carol, headers={"If-Match": '"0"'}, expected=(200,412))
        modern = pool.submit(api, "PUT", path, change(0, {age: 99}), who=carol, expected=(200,409))
        old, new = legacy.result(), modern.result()
    assert sum(answer.get("code") == "STALE_REVISION" for answer in (old, new)) == 1
    winner = {trash: 48, count: 9, age: 123} if old == form else {age: 99}
    assert api("GET", path, who=carol) == dict(revision=1, values=winner)
    print("PASS the Files form and settings v1 serialize conditional saves and refuse duplicate choice keys")
    print("PASS Files and settings v1 share one revision, preserve omitted choices, refuse stale writes and restore defaults on reset")

def expired_receipt():
    path = "/settings/personal"
    first = json.loads((root / "personal-replay.json").read_text())
    assert api("PUT", path, first) == dict(revision=1, values=first["values"])
    prior = dict(first, values={"org.fuzzypeanut.files.keep-revisions": 16})
    assert api("PUT", path, prior, org="org-second", expected=409) == {"code": "STALE_REVISION"}
    assert api("GET", path, org="org-second") == dict(revision=1, values=prior["values"])
    print("PASS cleanup expires week-old retries without accepting a stale write or expiring a recent receipt in another tenant")

def personal_withdrawn():
    path = "/settings/personal"
    api("GET", path, expected=403)
    api("GET", "/settings/effective", expected=403)
    api("PUT", path, json.loads((root / "personal-replay.json").read_text()), expected=403)
    print("PASS withdrawn access also denies an exact replay of the first successful retention change")

def retention():
    assert api("GET", "/settings") == {"trashDays": 30, "keepRevisions": 25, "revisionDays": None}
    for bad in (dict(trashDays=0, keepRevisions=5), dict(trashDays=30, keepRevisions=0), dict(trashDays=366, keepRevisions=5),
                dict(trashDays=30, keepRevisions=5, revisionDays=0)):
        api("PUT", "/settings", bad, expected=400)
    # The chunk and its complete object can briefly coexist during consolidation.
    state = load_state()
    second_blob = state["notes_second_blob"]
    wait(lambda: stored(second_blob) == ["object"], "consolidation of the second revision", 60)
    assert (namespace("org-first") / second_blob / "object").read_bytes() == b"second editio"
    assert api("GET", "/content", params=dict(id=state["notes"], revision=2), binary=True)[0] == b"second editio"
    used = api("GET", "/usage")["used"]
    assert api("PUT", "/settings", dict(trashDays=1, keepRevisions=1)) == {"trashDays": 1, "keepRevisions": 1, "revisionDays": None}
    wait(lambda: len(api("GET", "/revisions", params=dict(id=state["notes"]))["items"]) == 1, "revision retention", 120)
    assert base64.b64encode(download(state["notes"])).decode() == state["notes_first"]
    api("GET", "/content", params=dict(id=state["notes"], revision=2), expected=404)
    wait(lambda: second_blob not in blobs(), "pruned revision content removal", 120)
    assert api("GET", "/usage")["used"] == used - 13
    doomed = upload("expiring.txt", b"trash me")
    api("POST", "/nodes/trash", dict(ids=[doomed["id"]]))
    save_state(expiring=doomed["id"])
    print("PASS retention settings validated; keeping one revision pruned older revisions and their unshared content")

def retention_applied():
    state = load_state()
    wait(lambda: all(i["id"] != state["expiring"] for i in api("GET", "/trash")["items"]), "trash retention", 120)
    api("PUT", "/settings", dict(trashDays=30, keepRevisions=25))
    print("PASS trash older than the member's retention period was deleted automatically")

def quota_override():
    usage = api("GET", "/usage")
    assert usage["quota"] == usage["used"] + 1000, usage
    assert api("POST", "/uploads", dict(parent="root", name="over.bin", size=1001), expected=507)["code"] == "QUOTA_EXCEEDED"
    assert api("GET", "/usage", who=other)["quota"] == QUOTA
    print("PASS an operator quota override applies to that member only")

def quota_default():
    assert api("GET", "/usage")["quota"] == QUOTA
    print("PASS clearing the override restores the storage profile default")

def administration():
    """PRD 0047 R1: quota administration on the separately permissioned administration route."""
    admin = dict(admin=True)
    # Authorization is enforced by the service: a workspace delegation, a member without the administrative
    # entitlement and another organization are all refused, whatever a browser shows.
    for kwargs in (dict(), dict(who=other, admin=True), dict(org="org-second", admin=True)):
        assert api("GET", "/admin/quotas", expected=403, **kwargs)["code"] == "ACCESS_DENIED", kwargs
        assert api("PUT", "/admin/quota", dict(member=other, bytes=1), expected=403, **kwargs)["code"] == "ACCESS_DENIED", kwargs
    assert api("GET", "/usage", who=other)["quota"] == QUOTA
    print("PASS the administration route refuses workspace delegations, members without the entitlement and other organizations")
    listed = api("GET", "/admin/quotas", **admin)
    assert listed["defaultQuota"] == QUOTA and listed["nextCursor"] is None, listed
    rows = {row["member"]: row for row in listed["items"]}
    mine = api("GET", "/usage")
    assert rows[alice] == dict(member=alice, used=mine["used"], reserved=mine["reserved"], quota=QUOTA, override=None), rows[alice]
    assert set(rows) <= {alice, other, carol} and all(set(row) == {"member", "used", "reserved", "quota", "override"} for row in rows.values())
    assert [row["member"] for row in listed["items"]] == sorted(rows)
    fresh = str(uuid4())
    assert api("GET", "/admin/quotas", params=dict(member=fresh), **admin)["items"] == [
        dict(member=fresh, used=0, reserved=0, quota=QUOTA, override=None)]
    print("PASS administrators list members' usage and limits by account ID, in order, and look up one account")
    for bad in (dict(member=other, bytes=0), dict(member=other, bytes=2 ** 50 + 1), dict(member="not-an-id", bytes=1),
                dict(member=other, bytes=1, extra=True), dict(member="00000000-0000-0000-0000-000000000000", bytes=1)):
        assert api("PUT", "/admin/quota", bad, expected=400, **admin)["code"] == "INVALID_REQUEST", bad
    print("PASS invalid quota changes are refused")
    changed = api("PUT", "/admin/quota", dict(member=other, bytes=5 * 1024 ** 3), **admin)
    assert changed["quota"] == changed["override"] == 5 * 1024 ** 3 and changed["member"] == other
    assert api("GET", "/usage", who=other)["quota"] == 5 * 1024 ** 3
    assert api("GET", "/usage")["quota"] == QUOTA
    # A limit below current usage refuses new uploads and deletes nothing.
    used, before = api("GET", "/usage")["used"], children()[0]
    assert used > 1
    api("PUT", "/admin/quota", dict(member=alice, bytes=used // 2), **admin)
    assert api("POST", "/uploads", dict(parent="root", name="over.bin", size=1), expected=507)["code"] == "QUOTA_EXCEEDED"
    assert api("GET", "/usage")["used"] == used and children()[0] == before
    print("PASS a browser-set limit applies to that member only; a limit below usage stops uploads and deletes nothing")
    for member in (alice, other):
        reset = api("PUT", "/admin/quota", dict(member=member, bytes=None), **admin)
        assert reset["override"] is None and reset["quota"] == QUOTA
    assert api("GET", "/usage", who=other)["quota"] == QUOTA and api("GET", "/usage")["quota"] == QUOTA
    assert all(row["override"] is None for row in api("GET", "/admin/quotas", **admin)["items"])
    print("PASS returning a member to the default removes the override")

def administration_withdrawn():
    assert api("GET", "/admin/quotas", admin=True, expected=403)["code"] == "ACCESS_DENIED"
    print("PASS a withdrawn administrator is refused on the next request")

def zip_of(archive):
    data = b""
    for seq in range(archive["chunks"]):
        data += base64.b64decode(api("GET", "/archive/chunk", params=dict(id=archive["id"], seq=seq))["data"])
    return data

def archives():
    state = load_state()
    archive = api("POST", "/archives", dict(id=state["docs"]), expected=201)
    assert archive["name"] == "Documents.zip"
    data = zip_of(archive)
    assert len(data) == archive["size"]
    with zipfile.ZipFile(io.BytesIO(data)) as bundle:
        assert bundle.testzip() is None
        names = bundle.namelist()
        assert "Documents/" in names and "Documents/Reports/" in names and "Documents/notes.txt" in names, names
        assert hashlib.sha256(bundle.read("Documents/Reports/Archive.bin")).hexdigest() == state["big_sha"]
        assert bundle.read("Documents/notes.txt") == download(state["notes"])
        assert not any("expiring" in n for n in names)
    api("POST", "/archives", dict(id=state["notes"]), expected=404)
    api("POST", "/archives", dict(id=state["docs"]), expected=404, who=other)
    api("GET", "/archive/chunk", params=dict(id=archive["id"], seq=0), expected=404, who=other)
    api("POST", "/shares", dict(granteeId=other, role="viewer"), params=dict(id=state["reports"]))
    shared = api("POST", "/archives", dict(id=state["reports"]), expected=201, who=other)
    api("GET", "/archive/chunk", params=dict(id=shared["id"], seq=0), who=other)
    api("DELETE", "/shares", params=dict(id=state["reports"], actor=other))
    api("GET", "/archive/chunk", params=dict(id=shared["id"], seq=0), expected=404, who=other)
    empty = api("POST", "/folders", dict(parent="root", name="Empty"), expected=201)
    with zipfile.ZipFile(io.BytesIO(zip_of(api("POST", "/archives", dict(id=empty["id"]), expected=201)))) as bundle:
        assert bundle.namelist() == ["Empty/"]
    print("PASS folder downloads are valid ZIP archives with verified content, exclude trash, follow shared access and stop when access is withdrawn")

def used_bytes():
    print(api("GET", "/usage")["used"])

def ui_seed():
    ready()
    print("PASS Files ready for the browser verification")

def capabilities():
    """org.fuzzypeanut.files.resources 1.0.0 (prds/files-capabilities.md, C-1 to C-4)."""
    org = "org-first"
    share = api("POST", "/folders", dict(parent="root", name="Capability share"), expected=201)
    deep = api("POST", "/folders", dict(parent=share["id"], name="Deep"), expected=201)
    report = upload("needle-report.txt", b"shared needle", parent=deep["id"])
    private = upload("needle-private.txt", b"private needle")
    api("POST", "/shares", dict(granteeId=other, role="viewer"), params=dict(id=share["id"]))
    api("POST", "/shares", dict(groupId="files-team", role="editor"), params=dict(id=share["id"]))

    def names(page):
        return sorted(i["name"] for i in page["items"])
    mine = api("GET", "/resources/search", params=dict(q="NEEDLE"))
    assert names(mine) == ["needle-private.txt", "needle-report.txt"], mine
    item = next(i for i in mine["items"] if i["name"] == "needle-report.txt")
    assert item["reference"] == dict(provider="org.fuzzypeanut.files", organization=org, id=report["id"], revision=None)
    assert item["kind"] == "file" and item["access"] == "owner" and item["revision"] == 1 and item["location"] == "Deep"
    assert item["target"] is None and item["source"] is None and item["size"] == len(b"shared needle")
    for who, access in ((other, "viewer"), (carol, "editor")):
        found = api("GET", "/resources/search", params=dict(q="needle"), who=who)
        assert [(i["name"], i["access"], i["location"]) for i in found["items"]] == [("needle-report.txt", access, "Deep")], found
        assert [i["name"] for i in api("GET", "/search", params=dict(q="needle"), who=who)["items"]] == ["needle-report.txt"]
        top = api("GET", "/resources/search", params=dict(q="capability"), who=who)["items"]
        assert [(i["name"], i["location"]) for i in top] == [("Capability share", "Shared with me")], top
    assert api("GET", "/resources/search", params=dict(q="needle", kinds="folder"))["items"] == []
    page = api("GET", "/resources/search", params=dict(q="needle", limit=1))
    assert len(page["items"]) == 1 and page["nextCursor"]
    rest = api("GET", "/resources/search", params=dict(q="needle", limit=1, after=page["nextCursor"]))
    assert [i["name"] for i in page["items"] + rest["items"]] == ["needle-private.txt", "needle-report.txt"]
    api("GET", "/resources/search", params=dict(q=""), expected=400)
    print("PASS search covers the member's own entries and entries shared individually or through a current group, inside shared folders, never unshared entries; location stops at the topmost share")

    shared = api("GET", "/resources", params=dict(parent="shared"), who=other)
    assert [(i["name"], i["kind"], i["access"]) for i in shared["items"]] == [("Capability share", "folder", "viewer")], shared
    assert shared["folder"]["name"] == "Shared with me" and shared["folder"]["reference"] is None
    inside = api("GET", "/resources", params=dict(parent=share["id"]), who=other)
    assert inside["folder"]["reference"]["id"] == share["id"] and inside["folder"]["access"] == "viewer" and inside["folder"]["path"] == []
    assert [i["name"] for i in inside["items"]] == ["Deep"]
    deeper = api("GET", "/resources", params=dict(parent=deep["id"]), who=other)
    assert [p["name"] for p in deeper["folder"]["path"]] == ["Capability share"], deeper["folder"]
    root = api("GET", "/resources", params=dict(kinds="folder"))
    assert "Capability share" in [i["name"] for i in root["items"]] and all(i["kind"] == "folder" for i in root["items"])
    assert root["folder"] == dict(reference=None, name="My files", access="owner", path=[])
    api("GET", "/resources", params=dict(parent=private["id"]), expected=404, who=other)
    api("GET", "/resources", params=dict(kinds="file,file"), expected=400)
    print("PASS resources browse the member's own space, Shared with me and readable folders with references, access and visible paths only")

    resolved = api("GET", "/resources/resolve", params=dict(id=report["id"]), who=other)
    assert resolved["access"] == "viewer" and resolved["reference"]["revision"] is None
    api("GET", "/resources/resolve", params=dict(id=private["id"]), expected=404, who=other)
    first = api("GET", "/resources/resolve", params=dict(id=report["id"], revision=1), who=other)
    assert first["reference"]["revision"] == 1 and first["size"] == len(b"shared needle")
    api("GET", "/resources/resolve", params=dict(id=report["id"], revision=2), expected=404)
    api("GET", "/resources/resolve", params=dict(id=share["id"], revision=1), expected=404)
    print("PASS resolve returns an entry or named revision only while the member can read it")

    before = api("GET", "/usage")["used"]
    target = dict(provider="org.fuzzypeanut.documents", organization=org, id="doc-1", revision=None)
    link = api("POST", "/links", dict(parent=share["id"], name="Plan", target=target), expected=201)
    assert link["kind"] == "link" and link["target"] == target and link["size"] == 0 and link["contentType"] == ""
    again = api("POST", "/links", dict(parent=share["id"], name="Plan", target=target), expected=201)
    assert again["name"] == "Plan (1)"
    assert api("GET", "/usage")["used"] == before
    for bad in (dict(target, provider="org.fuzzypeanut.files"), dict(target, organization="org-second"), dict(target, id="bad id"),
                dict(target, provider="Documents"), dict(target, revision=0)):
        api("POST", "/links", dict(parent=share["id"], name="Bad", target=bad), expected=400)
    assert api("POST", "/links", dict(parent=share["id"], name="Viewer link", target=target), expected=403, who=other)["code"] == "PERMISSION_DENIED"
    api("POST", "/links", dict(parent=share["id"], name="Editor link", target=target), expected=201, who=carol)
    link_id = link["reference"]["id"]
    assert api("GET", "/node", params=dict(id=link_id))["target"] == target
    # Contract errors: a link, a missing entry and an unreadable entry are the same NOT_FOUND (no existence signal); a
    # malformed identifier (for example a client sending "undefined") is the versioned INVALID_REQUEST JSON error.
    unreadable = api("POST", "/folders", dict(parent="root", name="Unreadable"), expected=201, who=other)["id"]
    shapes = set()
    for who, ident in ((alice, link_id), (alice, str(uuid4())), (alice, unreadable), (carol, link_id), (other, link_id)):
        error = api("GET", "/content/chunk", params=dict(id=ident, seq=0), expected=404, who=who)
        shapes.add((error["code"], error["message"], tuple(sorted(error))))
    assert shapes == {("NOT_FOUND", "This item could not be found.", ("code", "message", "requestId"))}, shapes
    for params in (dict(id="undefined", seq=0), dict(id=link_id), dict(id=link_id, seq="x"), dict(id=link_id, seq=0, extra=1)):
        error = api("GET", "/content/chunk", params=params, expected=400)
        assert error["code"] == "INVALID_REQUEST" and set(error) == {"code", "message", "requestId"}, error
    api("GET", "/content", params=dict(id=link_id), expected=404)
    api("POST", "/uploads", dict(parent="root", name="x", size=1, replace=link_id), expected=404)
    listed = api("GET", "/nodes", params=dict(parent=share["id"]))["items"]
    assert [i["kind"] for i in listed] == ["folder", "link", "link", "link"], listed
    copied = api("POST", "/nodes/copy", dict(ids=[link_id], parent="root"))["copied"]
    assert api("GET", "/node", params=dict(id=copied[0]))["target"] == target
    api("POST", "/nodes/move", dict(ids=[copied[0]], parent=deep["id"]))
    api("POST", "/nodes/trash", dict(ids=[copied[0]]))
    api("POST", "/nodes/restore", dict(ids=[copied[0]]))
    archive = api("POST", "/archives", dict(id=share["id"]), expected=201)
    assert archive["entries"] == 3, archive  # the folder, Deep and needle-report.txt; links are omitted
    assert [i["name"] for i in api("GET", "/resources/search", params=dict(q="plan", kinds="link"))["items"]] == ["Plan", "Plan", "Plan (1)"]
    print("PASS links store only a same-organization reference: no content or quota, numbered names, editors only; they copy, move, trash and restore, and are omitted from archives and content reads")
    print("PASS link content reads are NOT_FOUND exactly like missing or unreadable entries, and malformed queries are the versioned INVALID_REQUEST error")

    source = dict(provider="org.fuzzypeanut.mail", label="Mail attachment")
    begun = api("POST", "/uploads", dict(parent=share["id"], name="needle-report.txt", size=5, source=source), expected=201, who=carol)
    api("PUT", "/upload", raw=b"mail!", params=dict(id=begun["id"], offset=0, sha256=sha(b"mail!")), who=carol)
    saved = api("POST", "/upload/complete", params=dict(id=begun["id"]), expected=201, who=carol)
    assert saved["source"] == source and saved["access"] == "editor"
    imported = api("GET", "/resources/resolve", params=dict(id=saved["id"]))
    assert imported["source"] == source and imported["access"] == "owner"
    numbered = upload("needle-report.txt", b"twice", parent=deep["id"])
    assert numbered["name"] == "needle-report (1).txt"
    for bad in (dict(source, label="x" * 129), dict(source, label=" "), dict(source, provider="mail"), dict(source, extra=1)):
        api("POST", "/uploads", dict(parent="root", name="s.txt", size=1, source=bad), expected=400)
    assert api("GET", "/usage")["used"] == before + len(b"mail!") + len(b"twice"), "imports are charged to the folder owner"
    save_state(cap_share=share["id"], cap_report=report["id"], cap_private=private["id"])
    print("PASS the display-only source label is validated, stored and returned; imports into a shared folder are charged to its owner and numbered on conflict")

def capabilities_withdrawn():
    state = load_state()
    member = dict(who=carol)
    api("GET", "/resources/resolve", params=dict(id=state["cap_report"]), expected=404, **member)
    assert api("GET", "/resources/search", params=dict(q="needle"), **member)["items"] == []
    assert api("GET", "/resources", params=dict(parent="shared"), **member)["items"] == []
    peer = dict(who=other)
    assert api("GET", "/resources/resolve", params=dict(id=state["cap_report"]), **peer)["access"] == "viewer"
    api("DELETE", "/shares", params=dict(id=state["cap_share"], actor=other))
    api("GET", "/resources/resolve", params=dict(id=state["cap_report"]), expected=404, **peer)
    api("GET", "/content/chunk", params=dict(id=state["cap_report"], seq=0), expected=404, **peer)
    assert api("GET", "/resources/search", params=dict(q="needle"), **peer)["items"] == []
    api("DELETE", "/shares", params=dict(id=state["cap_share"], group="files-team"))
    ids = [state["cap_share"], state["cap_private"]]
    api("POST", "/nodes/trash", dict(ids=ids))
    api("POST", "/nodes/delete", dict(ids=ids))
    print("PASS leaving the group or withdrawing an individual share removes the entries from resolve, browse, search and content reads on the next request")

def ui_verify():
    capped = api("GET", "/admin/quotas", params=dict(member=carol), admin=True)["items"][0]
    assert (capped["quota"], capped["override"]) == (QUOTA, 2 * QUOTA + 1)
    root_items = children()[0]
    assert {i["name"] for i in root_items} == {"Projects"}, root_items
    projects = children(root_items[0]["id"])[0]
    assert {i["name"] for i in projects} == {"dropped.txt", "big.bin", "photo.png", "Diagram.pdf", "Tone.wav", "Clip.webm", "Long.wav"}, projects
    previews = {i["name"]: (i["contentType"], i["preview"]) for i in projects}
    assert previews["Diagram.pdf"] == ("application/pdf", "pdf") and previews["Tone.wav"] == ("audio/x-wav", "audio"), previews
    assert previews["Clip.webm"] == ("video/webm", "video") and previews["Long.wav"] == ("audio/x-wav", None), previews
    assert api("GET", "/trash")["items"] == [] and api("GET", "/uploads")["items"] == []
    dropped = next(i for i in projects if i["name"] == "dropped.txt")
    assert [r["number"] for r in api("GET", "/revisions", params=dict(id=dropped["id"]))["items"]] == [3, 2, 1]
    assert download(dropped["id"]) == b"dropped content"
    assert api("GET", "/settings") == dict(trashDays=30, keepRevisions=25, revisionDays=None)
    # Initial edit, concurrent edit, one save despite retry, one count reset,
    # then the minimum trash period and its reset. Rejected writes leave no revision.
    assert api("GET", "/settings/personal") == dict(revision=6, values={})
    assert api("GET", "/shares", params=dict(id=root_items[0]["id"])) == {"people": [], "groups": []}
    usage = api("GET", "/usage")
    # Stored bytes include the retained second version of dropped.txt.
    assert usage["reserved"] == 0 and usage["used"] == sum(i["size"] for i in projects) + len(b"second version of the dropped file"), usage
    print("PASS the service state matches the browser actions: moves, copies, permanent deletion and the cancelled upload")

# ---- PRD 0048: WebDAV for connected devices ----
# Requests go straight to Files with synthetic device proofs, as the Gateway forwards them after Identity has bound
# the proof to the route (contracts/capabilities/dav-v1.md). The complete suite covers the real Gateway and Identity.

import xml.etree.ElementTree as ET
from urllib.parse import quote

dav_base = base + "/dav/"
DAV = "{DAV:}"

def dav(method, path="", body=None, headers=None, who=alice, org="org-first", device="webdav", books=("personal",),
        expected=None, auth=True):
    all_headers = {"Authorization": "Bearer " + token(org, who, device=device, books=books)} if auth else {}
    all_headers.update(headers or {})
    try:
        answer = urlopen(Request(dav_base + path, method=method, headers=all_headers, data=body), context=tls(), timeout=300)
    except HTTPError as error:
        answer = error
    with answer:
        payload = answer.read()
        if expected is not None:
            allowed = expected if isinstance(expected, (tuple, list, set)) else (expected,)
            assert answer.status in allowed, (method, path, answer.status, expected, payload[:400])
        return answer.status, answer.headers, payload

def href(*names, folder=False):
    return "/dav/webdav/" + "/".join(quote(n, safe="") for n in names) + ("/" if folder and names else "")

def path_of(*names, folder=False):
    return href(*names, folder=folder)[len("/dav/webdav/"):]

def statuses(payload):
    """href -> {property tag: (status, element)} from a multistatus body."""
    out = {}
    for response in ET.fromstring(payload).findall(DAV + "response"):
        props = {}
        for propstat in response.findall(DAV + "propstat"):
            code = int(propstat.find(DAV + "status").text.split()[1])
            for prop in propstat.find(DAV + "prop"):
                props[prop.tag] = (code, prop)
        out[response.find(DAV + "href").text] = props
    return out

def propfind(path, props=None, depth="1", **kwargs):
    body = None if props is None else ('<?xml version="1.0"?><D:propfind xmlns:D="DAV:"><D:prop>'
        + "".join(f"<D:{p}/>" for p in props) + "</D:prop></D:propfind>").encode()
    _, _, payload = dav("PROPFIND", path, body, {"Depth": depth, "Content-Type": "application/xml"}, expected=207, **kwargs)
    return statuses(payload)

def value(props, name):
    code, element = props[DAV + name]
    assert code == 200, (name, code)
    return element.text

def node_named(name, parent="root", **who):
    return next((item for item in children(parent, **who)[0] if item["name"] == name), None)

def webdav():
    status, headers, _ = dav("OPTIONS", expected=200)
    assert headers["DAV"] == "1, 2" and {m.strip() for m in headers["Allow"].split(",")} == {
        "OPTIONS", "PROPFIND", "PROPPATCH", "GET", "HEAD", "PUT", "DELETE", "MKCOL", "COPY", "MOVE", "LOCK", "UNLOCK"}, dict(headers)
    print("PASS W-1 OPTIONS advertises WebDAV classes 1 and 2 and exactly the supported methods")

    dav("PROPFIND", headers={"Depth": "0"}, auth=False, expected=401)
    dav("PROPFIND", headers={"Depth": "0"}, device=None, expected=401)
    dav("PROPFIND", headers={"Depth": "0"}, device="carddav", expected=401)
    dav("PROPFIND", headers={"Depth": "0"}, books=("other",), expected=401)
    dav("PROPFIND", headers={"Depth": "0"}, books=("personal", "x"), expected=401)
    try:
        urlopen(Request(base + "/usage", headers={"Authorization": "Bearer " + token("org-first", alice, device="webdav")}), context=tls(), timeout=30)
        raise AssertionError("a WebDAV device proof reached the JSON API")
    except HTTPError as error:
        assert error.code == 401, error.code
    print("PASS W-11 the DAV endpoint refuses no credential, browser proofs, CardDAV proofs and other scopes; the JSON API refuses device proofs")

    status, _, payload = dav("PROPFIND", headers={"Depth": "infinity"}, expected=403)
    assert b"propfind-finite-depth" in payload
    dav("PROPFIND", expected=403)
    dav("PROPFIND", path_of("No such folder", folder=True), headers={"Depth": "0"}, expected=404)
    usage = api("GET", "/usage")
    root = propfind("", ["resourcetype", "displayname", "quota-used-bytes", "quota-available-bytes", "getetag"], depth="0")
    assert list(root) == ["/dav/webdav/"], root
    props = root["/dav/webdav/"]
    assert props[DAV + "resourcetype"][1].find(DAV + "collection") is not None and value(props, "displayname") == "My files"
    assert int(value(props, "quota-used-bytes")) == usage["used"]
    assert int(value(props, "quota-available-bytes")) == usage["quota"] - usage["used"] - usage["reserved"]
    assert props[DAV + "getetag"][0] == 404
    print("PASS W-2 PROPFIND refuses infinite depth and missing paths; the root reports My files and RFC 4331 quota matching /usage")

    folder = "WebDAV test"
    dav("MKCOL", path_of(folder), expected=201)
    dav("MKCOL", path_of(folder), expected=405)
    dav("MKCOL", path_of("Missing", "child"), expected=409)
    dav("MKCOL", path_of("With body"), b"<x/>", {"Content-Type": "application/xml"}, expected=415)
    for bad in ("%2E%2E", "a%5Cb", "%20padded", "a%2Fb"):
        dav("MKCOL", bad, expected=400)
    unusual = "Café 100% (draft)"
    dav("MKCOL", path_of(folder, unusual), expected=201)
    made = node_named(folder)
    assert made and made["kind"] == "folder" and [i["name"] for i in children(made["id"])[0]] == [unusual]
    print("PASS W-3 MKCOL creates folders with spaces, non-ASCII and percent signs; existing, orphaned, bodied and invalid names are refused")

    small = b"hello over WebDAV\n"
    status, headers, _ = dav("PUT", path_of(folder, "hello.txt"), small, {"Content-Type": "text/plain"}, expected=201)
    etag = headers["ETag"]
    big = os.urandom(3 * CHUNK + 12345)
    def pieces(data, size=1 << 20):
        for offset in range(0, len(data), size):
            yield data[offset:offset + size]
    status, headers, _ = dav("PUT", path_of(folder, "big.bin"), pieces(big), expected=201)
    hello_node, big_node = node_named("hello.txt", made["id"]), node_named("big.bin", made["id"])
    assert sha(download(hello_node["id"])) == sha(small) and sha(download(big_node["id"])) == sha(big) and big_node["size"] == len(big)
    assert dav("GET", path_of(folder, "big.bin"), expected=200)[2] == big
    print("PASS W-4 PUT stores a small file and a multi-chunk file sent with chunked transfer encoding; GET and the JSON API return identical bytes")

    listing = propfind(path_of(folder, folder=True), ["getetag", "getcontentlength", "getcontenttype", "getlastmodified",
                                                     "creationdate", "resourcetype", "displayname", "supportedlock", "lockdiscovery"])
    hello_props = listing[href(folder, "hello.txt")]
    assert value(hello_props, "getetag") == etag and int(value(hello_props, "getcontentlength")) == len(small)
    assert value(hello_props, "getcontenttype") == "text/plain" and value(hello_props, "displayname") == "hello.txt"
    assert hello_props[DAV + "supportedlock"][0] == 200 and hello_props[DAV + "lockdiscovery"][0] == 200
    assert set(listing) == {href(folder, folder=True), href(folder, "hello.txt"), href(folder, "big.bin"), href(folder, unusual, folder=True)}, set(listing)
    status, headers, body = dav("HEAD", path_of(folder, "hello.txt"), expected=200)
    assert body == b"" and int(headers["Content-Length"]) == len(small) and headers["ETag"] == etag
    assert headers["Last-Modified"] == value(hello_props, "getlastmodified")
    status, headers, body = dav("GET", path_of(folder, "big.bin"), headers={"Range": f"bytes={CHUNK - 10}-{CHUNK + 9}"}, expected=206)
    assert body == big[CHUNK - 10:CHUNK + 10] and headers["Content-Range"] == f"bytes {CHUNK - 10}-{CHUNK + 9}/{len(big)}"
    dav("GET", path_of(folder, folder=True), expected=405)
    names = statuses(dav("PROPFIND", path_of(folder, "hello.txt"), b'<propfind xmlns="DAV:"><propname/></propfind>', {"Depth": "0"}, expected=207)[2])
    assert {DAV + "getetag", DAV + "getcontentlength", DAV + "resourcetype"} <= set(names[href(folder, "hello.txt")])
    unknown = statuses(dav("PROPFIND", path_of(folder, "hello.txt"), b'<propfind xmlns="DAV:" xmlns:z="urn:z"><prop><z:color/><getetag/></prop></propfind>',
                           {"Depth": "0"}, expected=207)[2])[href(folder, "hello.txt")]
    assert unknown["{urn:z}color"][0] == 404 and unknown[DAV + "getetag"][0] == 200
    print("PASS W-2 and W-5 PROPFIND lists encoded hrefs and live properties, 404s unknown ones and answers propname; HEAD, ranges across a chunk boundary and ETags agree")

    dav("PUT", path_of(folder, "hello.txt"), b"x", {"If-None-Match": "*"}, expected=412)
    dav("PUT", path_of(folder, "hello.txt"), b"x", {"If-Match": '"stale"'}, expected=412)
    revised = b"hello again, revised over WebDAV\n"
    status, headers, _ = dav("PUT", path_of(folder, "hello.txt"), revised, {"If-Match": etag}, expected=204)
    assert headers["ETag"] != etag
    revisions = api("GET", "/revisions", params=dict(id=hello_node["id"]))["items"]
    assert len(revisions) == 2, revisions
    first = min(r["number"] for r in revisions)
    assert api("GET", "/content", params=dict(id=hello_node["id"], revision=first), binary=True)[0] == small
    assert dav("GET", path_of(folder, "hello.txt"), expected=200)[2] == revised
    dav("PUT", path_of(folder, folder=True), b"x", expected=405)
    dav("PUT", path_of("Missing", "x.txt"), b"x", expected=409)
    print("PASS W-4 PUT over a file adds a revision (the previous one stays readable); conditional and misplaced PUTs are refused")

    destination = {"Destination": "https://fp.example" + href(folder, "renamed.txt")}
    dav("MOVE", path_of(folder, "hello.txt"), headers=destination, expected=201)
    dav("GET", path_of(folder, "hello.txt"), expected=404)
    assert node_named("renamed.txt", made["id"])["id"] == hello_node["id"]
    dav("PUT", path_of(folder, "other.txt"), b"other", expected=201)
    other_node = node_named("other.txt", made["id"])
    dav("MOVE", path_of(folder, "other.txt"), headers={"Destination": href(folder, "renamed.txt"), "Overwrite": "F"}, expected=412)
    dav("MOVE", path_of(folder, "other.txt"), headers={"Destination": href(folder, "renamed.txt"), "Overwrite": "T"}, expected=204)
    assert node_named("renamed.txt", made["id"])["id"] == other_node["id"]
    assert hello_node["id"] in [i["id"] for i in api("GET", "/trash")["items"]], "the overwritten file is not in the trash"
    dav("MOVE", path_of(folder, folder=True), headers={"Destination": href(folder, unusual, "inside", folder=True)}, expected=409)
    dav("MOVE", path_of(folder, "renamed.txt"), headers={"Destination": "/dav/carddav/books/personal/x.vcf"}, expected=502)
    dav("MOVE", path_of(folder, "renamed.txt"), headers={"Destination": href(folder, unusual, "moved.txt")}, expected=201)
    assert node_named("moved.txt", node_named(unusual, made["id"])["id"])["id"] == other_node["id"]
    print("PASS W-7 MOVE renames and moves, refuses Overwrite F, trashes an overwritten item, and refuses cycles and foreign destinations")

    used = api("GET", "/usage")["used"]
    dav("COPY", path_of(folder, "big.bin"), headers={"Destination": href(folder, "big copy.bin")}, expected=201)
    assert sha(dav("GET", path_of(folder, "big copy.bin"), expected=200)[2]) == sha(big)
    assert api("GET", "/usage")["used"] == used + len(big)
    dav("COPY", path_of(folder, folder=True), headers={"Destination": href("WebDAV copy", folder=True)}, expected=201)
    copied = propfind(path_of("WebDAV copy", folder=True), ["getetag"])
    assert value(copied[href("WebDAV copy", "big.bin")], "getetag") == value(propfind(path_of(folder, "big.bin"), ["getetag"], depth="0")[href(folder, "big.bin")], "getetag")
    assert href("WebDAV copy", unusual, folder=True) in copied
    dav("COPY", path_of(folder, folder=True), headers={"Destination": href("Shallow", folder=True), "Depth": "0"}, expected=403)
    print("PASS W-8 COPY of a file and of a folder tree copies content server-side with identical digests and charges the quota")

    lockinfo = b'<?xml version="1.0"?><D:lockinfo xmlns:D="DAV:"><D:lockscope><D:exclusive/></D:lockscope><D:locktype><D:write/></D:locktype><D:owner>suite</D:owner></D:lockinfo>'
    status, headers, payload = dav("LOCK", path_of(folder, "big.bin"), lockinfo, {"Content-Type": "application/xml", "Timeout": "Second-600"}, expected=200)
    lock_token = headers["Lock-Token"]
    assert lock_token.startswith("<opaquelocktoken:") and lock_token[1:-1].encode() in payload and b"lockdiscovery" in payload
    status, _, payload = dav("LOCK", path_of(folder, "big.bin"), headers={"If": f"({lock_token})"}, expected=200)
    assert lock_token[1:-1].encode() in payload
    status, _, payload = dav("LOCK", path_of(folder, "big.bin"), headers={"If": "(<opaquelocktoken:a&b>)"}, expected=200)
    assert ET.fromstring(payload).find(".//{DAV:}locktoken/{DAV:}href").text == "opaquelocktoken:a&b"
    hidden = f"a{chr(0x202e)}fdp.exe"
    for method, body in ("PUT", b"x"), ("MKCOL", None), ("LOCK", lockinfo):
        dav(method, path_of(folder, hidden), body, expected=400)
    dav("MOVE", path_of(folder, "big.bin"), headers={"Destination": href(folder, hidden)}, expected=400)
    dav("LOCK", path_of(folder, "new from lock.txt"), lockinfo, {"Content-Type": "application/xml"}, expected=201)
    assert node_named("new from lock.txt", made["id"])["size"] == 0
    dav("UNLOCK", path_of(folder, "big.bin"), headers={"Lock-Token": lock_token}, expected=204)
    _, _, payload = dav("PROPPATCH", path_of(folder, "big.bin"),
        b'<D:propertyupdate xmlns:D="DAV:" xmlns:Z="urn:schemas-microsoft-com:"><D:set><D:prop><Z:Win32LastModifiedTime>x</Z:Win32LastModifiedTime></D:prop></D:set></D:propertyupdate>',
        {"Content-Type": "application/xml"}, expected=207)
    patched = statuses(payload)[href(folder, "big.bin")]
    assert patched["{urn:schemas-microsoft-com:}Win32LastModifiedTime"][0] == 403
    print("PASS W-9 LOCK answers with a token and refreshes it, LOCK on a new name creates an empty file, UNLOCK succeeds, PROPPATCH is refused per property")

    trash_before = len(api("GET", "/trash")["items"])
    dav("DELETE", path_of("WebDAV copy", folder=True), expected=204)
    dav("PROPFIND", path_of("WebDAV copy", folder=True), headers={"Depth": "0"}, expected=404)
    trash = api("GET", "/trash")["items"]
    assert len(trash) == trash_before + 1 and trash[0]["name"] == "WebDAV copy", trash[:3]
    api("POST", "/nodes/restore", dict(ids=[trash[0]["id"]]))
    assert href("WebDAV copy", "big.bin") in propfind(path_of("WebDAV copy", folder=True), ["getetag"])
    dav("DELETE", path_of("WebDAV copy", folder=True), expected=204)
    dav("DELETE", "", expected=403)
    print("PASS W-6 DELETE moves a folder tree to the trash as one entry that the web application restores; the root cannot be deleted")

    # Isolation: another member and another organization see none of this; items shared with the member are not exposed.
    assert href(folder, folder=True) not in propfind("", ["displayname"], who=other)
    second = propfind("", ["displayname"], org="org-second")
    assert "/dav/webdav/" in second and href(folder, folder=True) not in second, list(second)
    dav("GET", path_of(folder, "big.bin"), who=other, expected=404)
    owen = api("POST", "/folders", dict(parent="root", name="Owen shared with Alice"), expected=201, who=other)
    api("POST", "/shares", dict(granteeId=alice, role="editor"), params=dict(id=owen["id"]), who=other)
    assert owen["id"] in [i["id"] for i in api("GET", "/shared")["items"]]
    assert href("Owen shared with Alice", folder=True) not in propfind("", ["displayname"])
    print("PASS W-11 members and organizations are isolated, and items shared with the member are not exposed over WebDAV")
    save_state(webdav_folder=made["id"])

def webdav_quota():
    """W-10: content over the quota is refused, with or without a declared length, and nothing is left behind."""
    admin = dict(admin=True)
    mine = api("GET", "/usage")
    before = blobs()
    api("PUT", "/admin/quota", dict(member=alice, bytes=mine["used"] + 1000), **admin)
    dav("PUT", path_of("over declared.bin"), os.urandom(2000), expected=507)
    api("PUT", "/admin/quota", dict(member=alice, bytes=mine["used"] + CHUNK + 1000), **admin)
    data = os.urandom(CHUNK + 5000)
    try:
        dav("PUT", path_of("over streamed.bin"), (data[i:i + (1 << 20)] for i in range(0, len(data), 1 << 20)), expected=507)
    except (ConnectionError, URLError) as error:  # the server may close while the client is still sending
        print(f"NOTE the streamed over-quota PUT ended with {type(error).__name__}")
    assert node_named("over declared.bin") is None and node_named("over streamed.bin") is None
    wait(lambda: api("GET", "/usage")["reserved"] == 0, "the refused upload's reservation to be released", seconds=30)
    assert api("GET", "/usage")["used"] == mine["used"]
    wait(lambda: blobs() <= before, "the refused upload's stored chunk to be removed")
    api("PUT", "/admin/quota", dict(member=alice, bytes=None), **admin)
    print("PASS W-10 over-quota PUTs return 507 with or without Content-Length and leave no file, reservation or stored object")

def webdav_withdrawn():
    dav("PROPFIND", headers={"Depth": "0"}, expected=403)
    dav("PROPFIND", headers={"Depth": "0"}, who=other, expected=207)
    print("PASS W-11 withdrawn Files access refuses the next WebDAV request while other members keep access")

# PRD 0048 increment 2: external folders. TEST FIXTURE ONLY: "fixture-external" is a second bucket of the test
# storage server, so its objects are visible here as files under the same volume.
external_storage = Path("/storage/fuzzypeanut-external/household")

def external_objects(org="org-first"):
    directory = external_storage / hashlib.sha256(org.encode()).hexdigest()[:32]
    return sorted(str(p.relative_to(directory)) for p in directory.rglob("*") if p.is_file()) if directory.exists() else []

def external_blobs(org="org-first"):
    return {path.split("/")[0] for path in external_objects(org)}

def external():
    admin = dict(admin=True)
    owen, member = dict(who=other), dict(who=carol)
    for kwargs in (dict(), dict(who=other, admin=True), dict(org="org-second", admin=True)):
        assert api("GET", "/admin/external", expected=403, **kwargs)["code"] == "ACCESS_DENIED", kwargs
        assert api("POST", "/admin/external", dict(name="X", destination="fixture-external", quotaBytes=1),
                   expected=403, **kwargs)["code"] == "ACCESS_DENIED", kwargs
    assert api("GET", "/admin/external", **admin) == {"folders": [], "destinations": [
        {"id": "denied", "name": "Denied by egress policy (test)"}, {"id": "fixture-external", "name": "Household bucket (test)"}]}
    print("PASS E-4 external folder administration refuses workspace delegations, members without the entitlement and other organizations")
    assert api("POST", "/admin/external", dict(name="X", destination="elsewhere", quotaBytes=1000), expected=400,
               **admin)["code"] == "UNKNOWN_DESTINATION"
    for bad in (dict(name="X", destination="fixture-external", quotaBytes=1000, endpoint="https://evil.example"),
                dict(name="X", destination="fixture-external", quotaBytes=1000, bucket="other"),
                dict(name="X", destination="fixture-external", quotaBytes=1000, credential={"accessKeyId": "a"}),
                dict(name="X", destination="fixture-external", quotaBytes=0), dict(name="a/b", destination="fixture-external", quotaBytes=1)):
        assert api("POST", "/admin/external", bad, expected=400, **admin)["code"] in ("INVALID_REQUEST", "INVALID_NAME"), bad
    print("PASS E-3 administrators choose only an operator-approved destination ID; no request names an endpoint, bucket or credential")
    quota = 3 * CHUNK
    folder = api("POST", "/admin/external", dict(name="Household archive", destination="fixture-external", quotaBytes=quota), expected=201, **admin)
    assert (folder["name"], folder["destination"], folder["available"], folder["quota"], folder["used"], folder["people"], folder["groups"]) \
        == ("Household archive", "fixture-external", True, quota, 0, [], []), folder
    assert api("POST", "/admin/external", dict(name="household ARCHIVE", destination="fixture-external", quotaBytes=1), expected=409, **admin)["code"] == "NAME_TAKEN"
    fid = folder["id"]
    for who in (owen, member, dict()):
        api("GET", "/nodes", params=dict(parent=fid), expected=404, **who)
        assert all(i["id"] != fid for i in api("GET", "/shared", **who)["items"])
    api("PUT", "/admin/external/access", dict(granteeId=other, role="editor"), params=dict(id=fid), **admin)
    api("PUT", "/admin/external/access", dict(groupId="files-team", role="viewer"), params=dict(id=fid), **admin)
    # A group the operator did not admit for Files gives nobody access and costs no one their other group access.
    granted = api("PUT", "/admin/external/access", dict(groupId="other-team", role="editor"), params=dict(id=fid), **admin)
    assert granted["people"] == [{"actorId": other, "role": "editor"}] and {g["groupId"] for g in granted["groups"]} == {"files-team", "other-team"}
    [entry] = [i for i in api("GET", "/shared", **owen)["items"] if i["id"] == fid]
    assert (entry["name"], entry["access"], entry["external"], entry["kind"]) == ("Household archive", "editor", True, "folder"), entry
    shared = api("GET", "/shared", **member)["items"]
    assert [(i["access"], i["external"]) for i in shared if i["id"] == fid] == [("viewer", True)] and any(i["name"] == "Reports" for i in shared)
    api("GET", "/nodes", params=dict(parent=fid), expected=404)
    api("GET", "/nodes", params=dict(parent=fid), expected=404, org="org-second")
    print("PASS E-5 the folder appears in Shared with me only for granted accounts and current members of an admitted group, with inherited access")

    primary = blobs()
    owen_usage = api("GET", "/usage", **owen)
    photos = api("POST", "/folders", dict(parent=fid, name="Photos"), expected=201, **owen)
    assert photos["external"] is True and photos["access"] == "editor"
    data = os.urandom(2 * CHUNK + 500)
    scan = upload("scan.bin", data, parent=photos["id"], **owen)
    note_text = b"stored on the external destination"
    note = upload("note.txt", note_text, parent=fid, **owen)
    assert note["preview"] == "text" and note["external"] is True
    assert blobs() <= primary, "nothing new is stored in the primary bucket"
    stored_blobs = external_blobs()
    assert len(stored_blobs) == 2, stored_blobs
    assert download(scan["id"], **owen) == data and download(scan["id"], **member) == data
    body, _ = api("GET", "/content", params=dict(id=scan["id"]), headers={"Range": f"bytes={CHUNK - 10}-{CHUNK + 9}"}, binary=True, expected=206, **owen)
    assert body == data[CHUNK - 10:CHUNK + 10]
    assert base64.b64decode(api("GET", "/content/chunk", params=dict(id=scan["id"], seq=2), **member)["data"]) == data[2 * CHUNK:]
    consolidated = lambda: all(external_objects() and [p.split("/")[1] for p in external_objects() if p.startswith(b + "/")] == ["object"] for b in stored_blobs)
    wait(consolidated, "consolidation on the external destination", 90)
    assert download(scan["id"], **owen) == data
    print("PASS E-6 content in an external folder is stored only in the destination's bucket and prefix, and reads back identically after consolidation")
    assert api("GET", "/usage", **owen) == owen_usage, "content in an external folder never counts toward a member's quota"
    [status] = api("GET", "/admin/external", **admin)["folders"]
    assert status["used"] == len(data) + len(note_text) and status["quota"] == quota, status
    assert api("POST", "/uploads", dict(parent=fid, name="over.bin", size=quota), expected=507, **owen)["code"] == "QUOTA_EXCEEDED"
    assert api("PUT", "/admin/external", dict(quotaBytes=4 * quota), params=dict(id=fid), **admin)["quota"] == 4 * quota
    print("PASS E-7 uploads are charged to the folder's own quota, which the administrator changes")

    revised = b"second version on the external destination"
    begun = api("POST", "/uploads", dict(parent="root", name="ignored", size=len(revised), replace=note["id"]), expected=201, **owen)
    api("PUT", "/upload", raw=revised, params=dict(id=begun["id"], offset=0, sha256=sha(revised)), **owen)
    after = api("POST", "/upload/complete", params=dict(id=begun["id"]), expected=201, **owen)
    assert download(note["id"], **owen) == revised
    assert api("GET", "/content", params=dict(id=note["id"], revision=1), binary=True, **owen)[0] == note_text
    api("POST", "/revision/restore", params=dict(id=note["id"], number=1), headers={"If-Match": f'"{after["revision"]}"'}, **owen)
    assert download(note["id"], **owen) == note_text
    assert [r["number"] for r in api("GET", "/revisions", params=dict(id=note["id"]), **owen)["items"]] == [3, 2, 1]
    print("PASS E-8 uploads over an external file add revisions, which download and restore")

    assert api("POST", "/shares", dict(granteeId=alice, role="viewer"), params=dict(id=photos["id"]), expected=404, **owen)["code"] == "NOT_FOUND"
    root_node = api("GET", "/node", params=dict(id=fid), **owen)
    assert api("PUT", "/node", dict(name="Mine now"), params=dict(id=fid), headers={"If-Match": f'"{root_node["revision"]}"'},
               expected=403, **owen)["code"] == "PERMISSION_DENIED"
    for path in ("/nodes/move", "/nodes/trash", "/nodes/delete"):
        api("POST", path, dict(ids=[fid], **({"parent": "root"} if path == "/nodes/move" else {})), expected=403, **owen)
    assert api("GET", "/node", params=dict(id=fid), **owen)["name"] == "Household archive"
    print("PASS E-10 members cannot share inside an external folder, or rename, move, trash or delete the folder itself")

    mine = upload("from-my-files.txt", b"copied into external storage", **owen)
    before = external_blobs()
    [into] = api("POST", "/nodes/copy", dict(ids=[mine["id"]], parent=fid), **owen)["copied"]
    assert download(into, **owen) == b"copied into external storage" and len(external_blobs() - before) == 1
    used = api("GET", "/usage", **owen)["used"]
    [back] = api("POST", "/nodes/copy", dict(ids=[scan["id"]], parent="root"), **owen)["copied"]
    assert download(back, **owen) == data and api("GET", "/usage", **owen)["used"] == used + len(data)
    for item, parent in ((mine["id"], fid), (scan["id"], "root")):
        assert api("POST", "/nodes/move", dict(ids=[item], parent=parent), expected=400, **owen)["code"] == "CROSS_OWNER_MOVE"
    api("POST", "/nodes/trash", dict(ids=[mine["id"], back]), **owen)
    api("POST", "/trash/empty", **owen)
    print("PASS E-11 copies into and out of an external folder are byte-identical and charged to the destination; moves across are refused")

    listing = propfind("", who=other)
    assert not any("Household" in href for href in listing), list(listing)
    print("PASS E-12 WebDAV does not show external folders")

    [scan_blob] = [b for b in stored_blobs if (external_storage / hashlib.sha256(b"org-first").hexdigest()[:32] / b / "object").stat().st_size == len(data)]
    target = external_storage / hashlib.sha256(b"org-first").hexdigest()[:32] / scan_blob / "object"
    content = bytearray(target.read_bytes())
    content[CHUNK + 5] ^= 0xFF
    target.write_bytes(bytes(content))
    assert api("GET", "/content/chunk", params=dict(id=scan["id"], seq=1), expected=502, **owen)["code"] == "CONTENT_CORRUPT"
    assert base64.b64decode(api("GET", "/content/chunk", params=dict(id=scan["id"], seq=0), **owen)["data"]) == data[:CHUNK]
    print("PASS E-13 one altered byte at the provider fails that chunk's integrity check")

    assert api("POST", "/nodes/trash", dict(ids=[note["id"]]), expected=409, **owen)["code"] == "NO_TRASH"
    assert download(note["id"], **owen) == note_text
    assert api("POST", "/nodes/delete", dict(ids=[note["id"]]), expected=403, **member)["code"] == "PERMISSION_DENIED"
    before = external_blobs()
    api("POST", "/nodes/delete", dict(ids=[note["id"]]), **owen)
    api("GET", "/node", params=dict(id=note["id"]), expected=404, **owen)
    assert api("GET", "/trash", **owen)["items"] == []
    wait(lambda: len(before - external_blobs()) == 2, "removal of a deleted external file's revisions from the bucket", 120)
    print("PASS E-9 external folders have no trash: trash is refused, editors delete permanently and viewers cannot; the content leaves the bucket")

    api("DELETE", "/admin/external/access", params=dict(id=fid, actor=other), **admin)
    api("GET", "/nodes", params=dict(parent=fid), expected=404, **owen)
    assert all(i["id"] != fid for i in api("GET", "/shared", **owen)["items"])
    assert children(fid, **member)[1]["access"] == "viewer"
    print("PASS E-5 withdrawing an account's grant denies its next request while group members keep access")

    blocked = api("POST", "/admin/external", dict(name="Unreachable", destination="denied", quotaBytes=1 << 30), expected=201, **admin)
    api("PUT", "/admin/external/access", dict(granteeId=other, role="editor"), params=dict(id=blocked["id"]), **admin)
    begun = api("POST", "/uploads", dict(parent=blocked["id"], name="x.txt", size=5), expected=201, **owen)
    assert api("PUT", "/upload", raw=b"hello", params=dict(id=begun["id"], offset=0, sha256=sha(b"hello")), expected=503, **owen)["code"] == "STORAGE_UNAVAILABLE"
    api("DELETE", "/upload", params=dict(id=begun["id"]), **owen)
    native = upload("still-native.txt", b"native folders keep working", **owen)
    assert download(native["id"], **owen) == b"native folders keep working"
    api("POST", "/nodes/trash", dict(ids=[native["id"]]), **owen)
    api("POST", "/trash/empty", **owen)
    print("PASS E-14 a destination Files' network does not admit fails with STORAGE_UNAVAILABLE and stores nothing; native folders keep working")

    api("DELETE", "/admin/external", params=dict(id=fid), **admin)
    api("DELETE", "/admin/external", params=dict(id=blocked["id"]), **admin)
    api("DELETE", "/admin/external", params=dict(id=fid), expected=404, **admin)
    api("GET", "/node", params=dict(id=fid), expected=404, **member)
    assert all(i["id"] != fid for i in api("GET", "/shared", **member)["items"])
    assert api("GET", "/admin/external", **admin)["folders"] == []
    wait(lambda: not external_objects(), "removal of the deleted external folder's content", 120)
    print("PASS E-15 deleting an external folder removes its grants and items, and its content leaves the bucket")

def listing():
    """A listing is one state of the folder, or ends with an error. run.sh wrote the folders few (1,500 items, which fit
    in one snapshot) and many (12,000 items with long names, which do not)."""
    ready()
    body = b'<?xml version="1.0"?><D:propfind xmlns:D="DAV:"><D:prop><D:displayname/></D:prop></D:propfind>'
    def names(folder, change=lambda: None):
        """The names in the folder. CHANGE happens after the answer has begun. None if the answer has no end."""
        link = begin_raw("PROPFIND", f"/api/v1/plugins/org.fuzzypeanut.files/dav/{folder}", alice, {"Depth": "1", "Content-Length": str(len(body))}, device="webdav")
        try:
            link.sock.sendall(body)
            answer = link.getresponse()
            assert answer.status == 207, answer.status
            data = answer.read(1000)
            change()
            try:
                data += answer.read()
            except (http.client.IncompleteRead, OSError):
                return None
        finally:
            link.close()
        found = [name.text for name in ET.fromstring(data).iter("{DAV:}displayname")][1:]
        assert len(found) == len(set(found)), "an item is listed twice"
        return set(found)
    prefixes = dict(few="item ", many="\U0001f600" * 60)
    few, many = ({f"{prefixes[folder]}{i:05}" for i in range(1, count + 1)} for folder, count in (("few", 1500), ("many", 12000)))
    assert names("few") == few and names("many", lambda: time.sleep(3)) == many
    for folder, items in ("few", few), ("many", many):
        first, last = min(items), max(items)
        for old, new in (last, prefixes[folder] + "00000"), (first, prefixes[folder] + "99999"):
            seen = names(folder, lambda: dav("MOVE", f"{folder}/{quote(old)}", headers={"Destination": href(folder, new, folder=True)}, expected=201))
            assert seen == (items if folder == "few" else None), (folder, seen and len(seen))
            items = items - {old} | {new}
            assert names(folder) == items
        seen = names(folder, lambda: dav("DELETE", folder, expected=204))
        assert seen == (items if folder == "few" else None), (folder, seen and len(seen))
    print("PASS a listing whose folder changes while it is read shows one state, or ends with an error if the folder is very large")
    dav("MKCOL", "busy", expected=201)
    attack([lambda i=i: dav("MKCOL", f"busy/{i}", expected=201) for i in range(400)])
    stop = threading.Event()
    def change():
        old = "0"
        while not stop.is_set():
            new = f"changed {time.time()}"
            dav("MOVE", f"busy/{quote(old)}", headers={"Destination": href("busy", new, folder=True)}, expected=201)
            old = new
    with concurrent.futures.ThreadPoolExecutor(1) as pool:
        changing = pool.submit(change)
        try:
            for _ in range(10):
                assert len(names("busy")) == 400
        finally:
            stop.set()
        changing.result()
    print("PASS a folder that changes all the time still has complete listings")

# ---- Many hostile requests at once ----------------------------------------------------------------------------------

HOSTILE = 48

class Member:
    """An ordinary member who works while others attack: every request must be answered, correctly and in time."""
    def __enter__(self):
        self.rounds, self.slowest, self.failure, self.stop = 0, 0.0, None, threading.Event()
        self.thread = threading.Thread(target=self.work)
        self.thread.start()
        return self

    def work(self):
        data = b"an ordinary file " * 4096
        def answered(call):
            begun = time.monotonic()
            try:
                result, seconds = timed(call)
            except AssertionError as error:
                raise AssertionError(f"after {time.monotonic() - begun:.1f} s") from error
            self.slowest = max(self.slowest, seconds)
            assert seconds < 30, f"an ordinary request took {seconds:.0f} s"
            return result
        try:
            while not self.stop.is_set() or self.rounds == 0:
                answered(lambda: api("GET", "/usage"))
                begun = answered(lambda: api("POST", "/uploads", dict(parent="root", name="ordinary.txt", size=len(data)), expected=201))
                answered(lambda: api("PUT", "/upload", raw=data, params=dict(id=begun["id"], offset=0, sha256=sha(data))))
                node = answered(lambda: api("POST", "/upload/complete", params=dict(id=begun["id"]), expected=201))
                assert answered(lambda: download(node["id"])) == data
                answered(lambda: propfind("", ["resourcetype"], depth="0"))
                answered(lambda: api("POST", "/nodes/trash", dict(ids=[node["id"]])))
                self.rounds += 1
        except Exception as error:
            self.failure = error

    def __exit__(self, kind, *_):
        self.stop.set()
        self.thread.join()
        if self.failure is not None:
            raise AssertionError(f"an ordinary member was not served: {self.failure!r}, {self.failure.__cause__!r}")
        if kind is None:
            print(f"MEASURE an ordinary member finished {self.rounds} rounds during the attack, the slowest answer after {self.slowest:.1f} s")

def attack(calls):
    """Runs CALLS, HOSTILE at a time, and returns their results."""
    with concurrent.futures.ThreadPoolExecutor(HOSTILE) as pool:
        return [call.result() for call in [pool.submit(call) for call in calls]]

def begin_raw(method, target, who, headers, device=None):
    """A request whose body the caller sends, or whose answer the caller reads, as slowly as it likes."""
    link = http.client.HTTPSConnection("client", 8080, context=tls(), timeout=60)
    link.connect()
    link.sock.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 64 * 1024)  # What is not read waits in Files, not here.
    link.putrequest(method, target)
    for name, value in {"Authorization": "Bearer " + token("org-first", who, device=device), **headers}.items():
        link.putheader(name, value)
    link.endheaders()
    return link

crowd = [other, carol]

def depth_seed():
    ready()
    upload("bottom.txt", b"a file from an earlier version")

def depth():
    """run.sh wrote a folder "old" with 300 levels, as an earlier version allowed, and a file at the bottom."""
    old = [item for item in children()[0] if item["name"] == "old"][0]["id"]
    before = blobs()
    api("POST", "/nodes/trash", dict(ids=[old]))
    api("POST", "/nodes/delete", dict(ids=[old]))
    wait(lambda: len(blobs()) < len(before), "removal of the content at the bottom of the old folder", 90)
    assert api("GET", "/usage")["used"] == 0 and not children()[0]
    parent = "root"
    for level in range(250):
        parent = api("POST", "/folders", dict(parent=parent, name=f"{level}"), expected=201)["id"]
    assert api("POST", "/folders", dict(parent=parent, name="deeper"), expected=400)["code"] == "TOO_DEEP"
    upload("bottom.txt", b"a file at the deepest level", parent=parent)
    pair = api("POST", "/folders", dict(parent="root", name="pair"), expected=201)["id"]
    api("POST", "/folders", dict(parent=pair, name="inner"), expected=201)
    assert api("POST", "/nodes/copy", dict(ids=[pair], parent=parent), expected=400)["code"] == "TOO_DEEP"
    dav("MOVE", "pair", headers={"Destination": href(*map(str, range(249)), "pair", folder=True)}, expected=400)
    # Its old folder moved down while it was in the trash, and its name was taken.
    api("POST", "/nodes/trash", dict(ids=[pair]))
    again = api("POST", "/folders", dict(parent="root", name="pair"), expected=201)["id"]
    [item] = api("POST", "/nodes/restore", dict(ids=[pair]))["restored"]
    assert item["parent"] is None and item["name"] != "pair", item
    low = api("POST", "/folders", dict(parent=again, name="low"), expected=201)["id"]
    api("POST", "/folders", dict(parent=low, name="lower"), expected=201)
    api("POST", "/nodes/trash", dict(ids=[low]))
    dav("MOVE", "pair", headers={"Destination": href(*map(str, range(248)), "pair", folder=True)}, expected=(201, 204))
    [item] = api("POST", "/nodes/restore", dict(ids=[low]))["restored"]
    assert item["parent"] is None, item
    print("PASS folders are limited to 250 levels, and deeper ones from before are trashed and deleted with their content")

def purge_seed():
    ready()
    for where in dict(), dict(org="org-second"):
        folder = api("POST", "/folders", dict(parent="root", name="Project"), expected=201, **where)["id"]
        large = upload("large.bin", os.urandom(2 * CHUNK + 5), parent=folder, **where)
        upload("small.txt", b"small", parent=folder, **where)
        upload("trashed.txt", b"trashed", **where)
        trashed = [item["id"] for item in children(**where)[0] if item["name"] == "trashed.txt"]
        api("POST", "/nodes/trash", dict(ids=trashed), **where)
        if not where:  # The directory of org-second shows only one account; run.sh adds that grant.
            api("POST", "/shares", dict(granteeId=other, role="viewer"), params=dict(id=folder))
        api("PUT", "/favorite", params=dict(id=large["id"]), **where)
        api("GET", "/content/chunk", params=dict(id=large["id"], seq=0), **where)
        api("POST", "/archives", dict(id=folder), expected=201, **where)
        begun = api("POST", "/uploads", dict(parent="root", name="begun.bin", size=2 * CHUNK), expected=201, **where)
        part = os.urandom(CHUNK)
        api("PUT", "/upload", raw=part, params=dict(id=begun["id"], offset=0, sha256=sha(part)), **where)
    assert len(blobs()) == len(blobs("org-second")) == 5, (len(blobs()), len(blobs("org-second")))
    # An archive that the service did not finish; run.sh writes its record, which says that it has no chunks.
    for seq in range(2):
        chunk = namespace("org-first") / ("a" * 32) / f"{seq:08}"
        chunk.parent.mkdir(exist_ok=True)
        chunk.write_bytes(b"part of an archive")
    print("PASS two organizations have content, versions, shares, trash, an archive and an unfinished upload")

def purge_done():
    ready()
    assert children() == ([], {"id": None, "name": "My files", "path": [], "access": "owner", "shared": False})
    assert not objects(), objects()
    [folder] = [item for item in children(org="org-second")[0] if item["kind"] == "folder"]
    [large] = [item for item in children(folder["id"], org="org-second")[0] if item["name"] == "large.bin"]
    assert len(download(large["id"], org="org-second")) == 2 * CHUNK + 5
    assert len(blobs("org-second")) == 5
    print("PASS all content of the purged organization is gone without the service, and none of the other one")

def purge_running():
    wait(lambda: not objects("org-second"), "removal of content marked while the service runs", 120)
    print("PASS a running service removes marked content too")

def pool_ready():
    ready()

def given_up():
    """More requests than Files has connections wait for a lock that run.sh holds, and their clients go away."""
    time.sleep(2)
    links = [begin_raw("GET", "/api/v1/plugins/org.fuzzypeanut.files/nodes?parent=root", other, {}) for _ in range(40)]
    time.sleep(3)
    for link in links:
        link.close()
    print("PASS 40 requests were given up while their statements waited")

def pool():
    """More requests at once than Files has connections, while run.sh holds a lock that they need."""
    time.sleep(2)
    attack([lambda: api("GET", "/nodes", params=dict(parent="root"), expected=(200, 503)) for _ in range(32)])

def hostile_names():
    ready()
    before = {who: children(who=who)[0] for who in crowd}
    names = ["x" * 200_000, "a/b", "..", "\0", "tab\tname", "é" * 200, " ", "back\\slash"]
    paths = ["%2e%2e", "a%2Fb", "%00", "%ff", "x" * 5000, "/".join("a" * 3000), "%20x", "a%5Cb"]
    def one(i):
        who, name, path = crowd[i % 2], names[i // 6 % 8], paths[i // 6 % 8]
        [lambda: api("POST", "/folders", dict(parent="root", name=name), who=who, expected=400),
         lambda: api("POST", "/uploads", dict(parent="root", name=name, size=5), who=who, expected=400),
         lambda: api("POST", "/folders", raw=b'{"parent":"root","name":' + b"[" * 100_000, headers={"Content-Type": "application/json"}, who=who, expected=400),
         lambda: dav("MKCOL", path, who=who, expected=(400, 409)),
         lambda: dav("PUT", path, b"x", who=who, expected=(400, 409)),
         lambda: api("GET", "/nodes", params=dict(parent=path), who=who, expected=400)][i % 6]()
    with Member():
        attack([lambda i=i: one(i) for i in range(6 * HOSTILE)])
    assert {who: children(who=who)[0] for who in crowd} == before
    print(f"PASS {HOSTILE} requests at once with names that are not allowed are all refused and create nothing")

def hostile_chunks():
    ready()
    data = os.urandom(CHUNK)
    uploads = {who: api("POST", "/uploads", dict(parent="root", name="hostile.bin", size=2 * CHUNK), who=who, expected=201)["id"] for who in crowd}
    kinds = [(data, sha(b"other"), 422), (data + b"x", sha(data + b"x"), 413), (data[:-1], sha(data[:-1]), 400),
             (data, "a" + "é" * 31 + "a", 400)]
    def one(i):
        raw, digest, expected = kinds[i // 2 % 4]
        who = crowd[i % 2]
        # Files may also be too busy to take the body. What it answers must never be a success.
        try:
            api("PUT", "/upload", raw=raw, params=dict(id=uploads[who], offset=0, sha256=digest), who=who, expected=(expected, 503), binary=True)
        except URLError:
            assert expected == 413  # refused by its declared length before all of it was sent
    with Member():
        attack([lambda i=i: one(i) for i in range(4 * HOSTILE)])
    for who, upload_id in uploads.items():
        assert api("GET", "/upload", params=dict(id=upload_id), who=who)["received"] == 0
        api("PUT", "/upload", raw=data, params=dict(id=upload_id, offset=0, sha256=sha(data)), who=who)
        api("DELETE", "/upload", params=dict(id=upload_id), who=who)
    print(f"PASS {HOSTILE} corrupt, oversized and short chunks at once are refused, and the upload can then go on")

def hostile_held():
    ready()
    # Begun and never continued, up to the limit for each member.
    begun = {who: [] for who in crowd}
    for who in crowd:
        while True:
            answer = api("POST", "/uploads", dict(parent="root", name="never.bin", size=CHUNK), who=who, expected=(201, 429))
            if "id" not in answer:
                break
            begun[who].append(answer["id"])
    path = "/api/v1/plugins/org.fuzzypeanut.files"
    part = bytes(CHUNK - 1)
    def hold(i):
        """All of a chunk except its last byte."""
        who = crowd[i % 2]
        query = urlencode(dict(id=begun[who][i % len(begun[who])], offset=0, sha256=sha(part)))
        link = begin_raw("PUT", f"{path}/upload?{query}", who, {"Content-Length": str(CHUNK)}) if i % 4 < 2 \
            else begin_raw("PUT", f"{path}/dav/held-{i}.bin", who, {"Content-Length": str(CHUNK)}, device="webdav")
        try:
            link.sock.settimeout(10)
            link.sock.sendall(part)
        except OSError:
            pass  # Files may refuse the request or stop reading it.
        return link
    for who in crowd:
        for upload_id in begun[who][len(begun[who]) // 2:]:
            api("DELETE", "/upload", params=dict(id=upload_id), who=who)
        begun[who] = begun[who][:len(begun[who]) // 2]
    with Member():
        links = attack([lambda i=i: hold(i) for i in range(HOSTILE)])
        time.sleep(20)
        for link in links:
            link.close()
    for who in crowd:
        for upload_id in begun[who]:
            api("DELETE", "/upload", params=dict(id=upload_id), who=who)
        wait(lambda: api("GET", "/usage", who=who)["reserved"] == 0, "release of the abandoned uploads", 60)
        assert not [item for item in children(who=who)[0] if item["name"].startswith("held-")]
    print(f"PASS {HOSTILE} uploads at once that stop before their last byte hold up nobody and leave nothing behind")

def hostile_xml():
    ready()
    for who in crowd:
        dav("MKCOL", "many", who=who, expected=201)
        attack([lambda i=i: dav("MKCOL", f"many/{i}", who=who, expected=201) for i in range(250)])  # more than one page
    def find(inner, names=""):
        return f'<?xml version="1.0"?><D:propfind xmlns:D="DAV:"{names}><D:prop>{inner}</D:prop></D:propfind>'.encode()
    refused = [find("<a>" * 8000 + "</a>" * 8000), find("<a/>" * 15000), b"<a>" * 20000,
               b'<!DOCTYPE x [<!ENTITY a "aaaaaaaaaa"><!ENTITY b "&a;&a;&a;&a;&a;&a;">]>' + find("<a>&b;</a>"), find("x" * 1024 * 1024)]
    # Within every limit of the request, but each property repeats the namespace in the answer for each item.
    large = [find("<x:a/>" * 1000, f' xmlns:x="urn:{"n" * 55_000}"'), find("<x:a/>" * 1000, f' xmlns:x="{"&amp;" * 11_000}"'),
             find("<D:supportedlock/>" * 1000), find("<a " + "".join(f"a{i}='' " for i in range(6000)) + "/>")]
    def one(i):
        who, body, expected = crowd[i % 2], refused[i // 4 % 5], (400, 413, 503)
        method = ("PROPFIND", "PROPPATCH")[i // 2 % 2]
        if i % 4 >= 2:
            method, body, expected = "PROPFIND", large[i // 4 % 4], (207, 400, 413, 503, 507)
        link = begin_raw(method, "/api/v1/plugins/org.fuzzypeanut.files/dav/many", who, {"Depth": "1", "Content-Length": str(len(body))}, device="webdav")
        try:
            try:
                link.sock.sendall(body)
            except OSError:
                assert len(body) > 1024 * 1024  # refused before all of it was sent
                return
            answer = link.getresponse()
            assert answer.status in expected, (method, i, answer.status)
            while answer.read(1024 * 1024):
                pass
        finally:
            link.close()
    with Member():
        attack([lambda i=i: one(i) for i in range(4 * HOSTILE)])
    for who in crowd:
        assert len(propfind("many", ["displayname"], who=who)) == 251
    print(f"PASS {HOSTILE} deep, wide, oversized or multiplying XML requests at once are refused or answered")

def hostile_listings():
    """Folders with fewer items than a page, and answers that nobody reads."""
    ready()
    for who in crowd:
        dav("MKCOL", "few", who=who, expected=201)
        attack([lambda i=i: dav("MKCOL", f"few/{i}", who=who, expected=201) for i in range(199)])
    def hold(i):
        names = "'" * 8000 if i % 2 else "n" * 8000
        body = f'<?xml version="1.0"?><D:propfind xmlns:D="DAV:" xmlns:x="{names}"><D:prop><x:a/></D:prop></D:propfind>'.encode()
        link = begin_raw("PROPFIND", "/api/v1/plugins/org.fuzzypeanut.files/dav/few", crowd[i // 2 % 2],
                         {"Depth": "1", "Content-Length": str(len(body))}, device="webdav")
        link.sock.sendall(body)
        return link
    with Member():
        links = attack([lambda i=i: hold(i) for i in range(2 * HOSTILE)])
        time.sleep(20)
        for link in links:
            link.close()
    for who in crowd:
        assert len(propfind("few", ["displayname"], who=who)) == 200
    print(f"PASS {2 * HOSTILE} listings of a small folder at once that nobody reads hold up nobody")

def hostile_archives():
    ready()
    data = os.urandom(2 * CHUNK)
    folders = {}
    for who in crowd:
        folders[who] = api("POST", "/folders", dict(parent="root", name="Archive"), who=who, expected=201)["id"]
        for i in range(3):
            upload(f"{i}.bin", data, parent=folders[who], who=who)
    # A few hundred items whose paths are long. The names of a folder count, not only its items and their size.
    deep = {}
    for who in crowd:
        parent = deep[who] = api("POST", "/folders", dict(parent="root", name="Deep"), who=who, expected=201)["id"]
        for _ in range(200):
            parent = api("POST", "/folders", dict(parent=parent, name="n" * 255), who=who, expected=201)["id"]
        attack([lambda i=i: api("POST", "/folders", dict(parent=parent, name=f"{i:0250}"), who=who, expected=201) for i in range(400)])
    with Member():
        attack([lambda i=i: api("POST", "/archives", dict(id=deep[crowd[i % 2]]), who=crowd[i % 2], expected=(413, 429, 503)) for i in range(HOSTILE)])
    for who in crowd:
        assert api("POST", "/archives", dict(id=deep[who]), who=who, expected=413)["code"] == "ARCHIVE_TOO_LARGE"
    print(f"PASS {HOSTILE} downloads at once of folders with long paths are refused")

    before = blobs()
    link = begin_raw("POST", "/api/v1/plugins/org.fuzzypeanut.files/archives", other, {"Content-Type": "application/json", "Content-Length": "45"})
    link.sock.sendall(json.dumps(dict(id=folders[other]), separators=(",", ":")).encode())
    wait(lambda: len(blobs()) > len(before), "the first stored part of an archive", 20, 0.02)
    link.close()
    wait(lambda: blobs() <= before, "removal of an archive that nobody waits for", 90)
    print("PASS an archive whose download is given up while it is prepared is removed")

    def one(i):
        answer = api("POST", "/archives", dict(id=folders[crowd[i % 2]]), who=crowd[i % 2], expected=(201, 429, 503))
        return "chunks" in answer and (crowd[i % 2], answer)
    with Member():
        made = [answer for answer in attack([lambda i=i: one(i) for i in range(HOSTILE)]) if answer]
    assert made
    for who in crowd:
        assert len([1 for maker, _ in made if maker == who]) <= 3, "more archives at once than one member may have"
    who, archive = made[0]
    parts = [base64.b64decode(api("GET", "/archive/chunk", params=dict(id=archive["id"], seq=i), who=who)["data"]) for i in range(archive["chunks"])]
    assert zipfile.ZipFile(io.BytesIO(b"".join(parts))).testzip() is None
    save_state(hostile_folders=folders)
    print(f"PASS {HOSTILE} folder downloads begun at once stay within the limit for each member, and the archives are whole")

def hostile_readers():
    ready()
    files = {who: children(folder, who=who)[0] for who, folder in load_state()["hostile_folders"].items()}
    path = "/api/v1/plugins/org.fuzzypeanut.files"
    def hold(i):
        """Asks for a large answer and does not read it."""
        who = crowd[i % 2]
        node = files[who][i % 3]["id"]
        return begin_raw("GET", f"{path}/content?id={node}" if i % 4 < 2 else f"{path}/content/chunk?id={node}&seq=1", who, {})
    with Member():
        links = attack([lambda i=i: hold(i) for i in range(HOSTILE)])
        time.sleep(20)
        for link in links:
            link.close()
    print(f"PASS {HOSTILE} large downloads at once that nobody reads hold up nobody")

def standing_still():
    """A member's places are all taken by uploads that stop shortly before their end. Another upload gets one soon."""
    ready()
    def stop(i):
        link = begin_raw("PUT", f"/api/v1/plugins/org.fuzzypeanut.files/dav/still-{i}.bin", carol, {"Content-Length": str(CHUNK)}, device="webdav")
        link.sock.sendall(bytes(CHUNK - 64 * 1024))
        return link
    links = attack([lambda i=i: stop(i) for i in range(4)])
    time.sleep(2)
    begun = time.monotonic()
    dav("PUT", "goes on.bin", b"x" * 1024, who=carol, expected=201)
    waited = time.monotonic() - begun
    for link in links:
        link.close()
    assert 10 < waited < 60, waited
    print(f"PASS transfers that stand still lose their places to others after {waited:.0f} s, however much they had sent")

def slow_line():
    """Transfers at 0.5 Mbit/s, more than one member has places for, so that some always wait: all of them finish."""
    ready()
    data = os.urandom(CHUNK)
    node = upload("slow.bin", data, who=other)["id"]
    path, step = "/api/v1/plugins/org.fuzzypeanut.files", 16 * 1024
    def pace(begun, done):
        time.sleep(max(0, begun + done / (64 * 1024) - time.monotonic()))
    def down():
        link = begin_raw("GET", f"{path}/content?id={node}", other, {})
        link.sock.settimeout(300)
        answer, got, begun = link.getresponse(), b"", time.monotonic()
        while part := answer.read(step):
            got += part
            pace(begun, len(got))
        assert got == data, len(got)
    def up(i):
        link = begin_raw("PUT", f"{path}/dav/slow-{i}.bin", carol, {"Content-Length": str(CHUNK)}, device="webdav")
        link.sock.settimeout(300)
        begun = time.monotonic()
        for offset in range(0, CHUNK, step):
            link.sock.sendall(data[offset:offset + step])
            pace(begun, offset + step)
        assert link.getresponse().status == 201
    attack([down for _ in range(6)] + [lambda i=i: up(i) for i in range(6)])
    print("PASS transfers over a slow line finish although others wait for their places")

phases = dict(standing_still=standing_still, hostile_listings=hostile_listings, pool_ready=pool_ready, given_up=given_up, purge_seed=purge_seed, purge_done=purge_done, purge_running=purge_running, depth=depth, depth_seed=depth_seed, listing=listing, slow_line=slow_line, pool=pool, hostile_names=hostile_names, hostile_chunks=hostile_chunks, hostile_held=hostile_held, hostile_xml=hostile_xml,
              hostile_archives=hostile_archives, hostile_readers=hostile_readers, expired_receipt=expired_receipt, personal_retention=personal_retention, personal_withdrawn=personal_withdrawn, external=external, administration=administration, administration_withdrawn=administration_withdrawn, consolidation=consolidation, mismatched=mismatched, overlap=overlap, unclaimed=unclaimed, kept=kept, rescued=rescued, healed=healed, capabilities=capabilities, capabilities_withdrawn=capabilities_withdrawn, used_bytes=used_bytes, sharing=sharing, groups=groups, groups_withdrawn=groups_withdrawn, revisions=revisions, retention=retention,
              retention_applied=retention_applied, quota_override=quota_override, quota_default=quota_default, archives=archives, ui_seed=ui_seed, ui_verify=ui_verify, prepare=prepare, setup=setup, transfer=transfer, structure=structure, isolation=isolation, quota=quota,
              interrupted=interrupted, resumed=resumed, expiring=expiring, expired=expired, performance=performance,
              outage=outage, recovered=recovered, withdrawn=withdrawn, webdav=webdav, webdav_quota=webdav_quota,
              webdav_withdrawn=webdav_withdrawn)
if __name__ == "__main__":
    if sys.argv[1].startswith("managed_"):
        import managed_retention
        managed_retention.phases[sys.argv[1]]()
    else:
        phases[sys.argv[1]]()
