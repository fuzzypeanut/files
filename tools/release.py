"""Release helpers: the OCI image index, the package and the signed source index. Python standard library plus
openssl. Adapted from the Rust plugin template (fuzzypeanut/plugin-template-rust, tools/release.py); Files signs its
manifest with its own package.py, which the platform's installer runs too, so this file also assembles and verifies
that package.

Run through tools/release.sh, in the pinned Python container. The formats are the platform's:
PRD 0040 (an OCI index with BuildKit SBOM and provenance attestations, notice and Trivy referrers)
and the source index v1 of PRD 0031 (contracts/sources/v1.md), signed like plugin manifests.

  [--amd64-only] merge AMD64_ARCHIVE [ARM64_ARCHIVE] LAYOUT TAG
      Combine the selected single-platform OCI archives of `release.sh image` into one OCI image layout whose index lists
      each platform with its SBOM and provenance attestations, tagged TAG. Prints the index digest.
  [--amd64-only] referrers [--missing] DISCOVERED
      Check `oras discover --format json` output: per platform, one notice bundle and one Trivy report. With
      --missing, print each one that is absent as "ARTIFACT_TYPE ARCH" instead.
  package --manifest FILE --blobs DIR --out DIR
      Write the package: DIR/manifest.json (the manifest package.py signed) and every file it names by
      {path, digest} at its path, taken from package.py's staged blobs.
  verify --package DIR --public-key PUB
      Recompute every file digest and verify the manifest signature, as the Registry does at admission.
  source --site DIR --package DIR --layout DIR --serial N --index-key KEY [--previous DIR] [--name NAME]
         [--days N] [--host HOST]...
      Write the source tree a publisher hosts: DIR/index.json, signed with the index key, listing the new version
      (the signed package in --package, its image in --layout) after every version of --previous, a verified copy of
      the earlier tree, and DIR/blobs/sha256/<hex> holding every package file the index lists. A plugin keeps its
      newest 32 versions. Image blobs stay in the registry; `release.sh mirror` adds them for an offline copy.
  resign --site DIR --previous DIR --serial N --index-key KEY [--days N]
      Re-sign the previous tree with a new serial and expiry, changing nothing else.
  fetch URL DIR
      Download the tree published at URL (index.json and the package files of every version it lists) into DIR.
      Prints nothing and leaves DIR absent when URL serves no index.json yet (the first release).
"""
import argparse
import base64
from datetime import datetime, timedelta, timezone
import hashlib
import io
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
import urllib.error
import urllib.request


def fail(message):
    sys.exit(f"ERROR: {message}")


def digest(data: bytes) -> str:
    return "sha256:" + hashlib.sha256(data).hexdigest()


def b64url(data: bytes) -> str:
    return base64.urlsafe_b64encode(data).decode().rstrip("=")


def canonical(document: dict) -> bytes:
    """RFC 8785 canonical JSON of a manifest or index without integrity.signature. Python's sorted, compact output
    equals JCS when every key is ASCII and every number is an integer, which this function enforces."""
    def check(value):
        if isinstance(value, dict):
            for key, item in value.items():
                if not key.isascii():
                    fail(f"key {key!r} is not ASCII")
                check(item)
        elif isinstance(value, list):
            for item in value:
                check(item)
        elif isinstance(value, float):
            fail("numbers must be integers")
    unsigned = json.loads(json.dumps(document))
    unsigned["integrity"].pop("signature", None)
    check(unsigned)
    return json.dumps(unsigned, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode()


def openssl(*args, data: bytes | None = None) -> bytes:
    return subprocess.run(["openssl", *map(str, args)], input=data, check=True, capture_output=True).stdout


ARCHITECTURES = ("amd64", "arm64")
INDEX = "application/vnd.oci.image.index.v1+json"
NOTICES_TYPE = "application/vnd.fuzzypeanut.notices.v1+tar"
TRIVY_TYPE = "application/vnd.fuzzypeanut.trivy.v1+json"
PLATFORM = "org.fuzzypeanut.platform"
VERSIONS = 32
STAMP = "%Y-%m-%dT%H:%M:%SZ"


def blob(layout, descriptor):
    content = (Path(layout) / "blobs" / "sha256" / descriptor["digest"].removeprefix("sha256:")).read_bytes()
    if len(content) != descriptor["size"] or digest(content) != descriptor["digest"]:
        fail(f"OCI descriptor {descriptor['digest']} does not match its bytes")
    return content


def verify_notices(layout, image, arch, sidecar):
    """Only attach the notice files carried by this architecture's release image."""
    prefix = "usr/share/licenses/fuzzypeanut/files/"
    embedded = {}
    for layer in json.loads(blob(layout, image))["layers"]:
        with tarfile.open(fileobj=io.BytesIO(blob(layout, layer))) as fs:
            for entry in fs:
                path = entry.name.removeprefix("./")
                if entry.isfile() and path.startswith(prefix):
                    embedded[path.removeprefix(prefix)] = fs.extractfile(entry).read()
    required = {"LICENSE", "NOTICE", "THIRD_PARTY_LICENSES.md", "THIRD-PARTY-NOTICES.txt", "components.cdx.json"}
    if any(not embedded.get(name) for name in required):
        fail(f"{arch}: incomplete release image notices")
    with tarfile.open(sidecar) as bundle:
        for entry in bundle:
            if entry.isdir() and entry.name == ".":
                continue
            name = entry.name.removeprefix("./")
            if not entry.isfile() or embedded.pop(name, None) != bundle.extractfile(entry).read():
                fail(f"{arch}: notice referrer differs from the image at {name}")
    if embedded:
        fail(f"{arch}: notice referrer missing {sorted(embedded)}")


def platform_children(layout, archive, arch):
    with tarfile.open(archive) as source:
        top = json.loads(source.extractfile("index.json").read())
        for member in source.getmembers():
            if member.isfile() and member.name.startswith("blobs/sha256/"):
                target = layout / member.name
                if not target.exists():
                    target.write_bytes(source.extractfile(member).read())
    wrapped, = top["manifests"]
    if wrapped["mediaType"] != INDEX:
        fail(f"{arch}: expected the BuildKit image index with attestations")
    children = json.loads(blob(layout, wrapped))["manifests"]
    images = [c for c in children if c.get("platform", {}).get("os") == "linux"]
    if len(images) != 1 or images[0]["platform"].get("architecture") != arch:
        fail(f"{arch}: expected exactly one linux/{arch} image")
    predicates = set()
    for child in children:
        annotations = child.get("annotations", {})
        if (annotations.get("vnd.docker.reference.type") == "attestation-manifest"
                and annotations.get("vnd.docker.reference.digest") == images[0]["digest"]):
            predicates |= {layer.get("annotations", {}).get("in-toto.io/predicate-type")
                           for layer in json.loads(blob(layout, child))["layers"]}
    if "https://spdx.dev/Document" not in predicates or not any(
            str(p).startswith("https://slsa.dev/provenance/") for p in predicates):
        fail(f"{arch}: SBOM or provenance attestation missing")
    if len(children) != 2:
        fail(f"{arch}: expected one image and its attestation manifest")
    verify_notices(layout, images[0], arch, Path(archive).with_name(f"{arch}.notices.tar"))
    return children


def merge(args):
    layout = Path(args.layout)
    (layout / "blobs" / "sha256").mkdir(parents=True)
    children = []
    if len(args.archives) != len(args.architectures):
        fail("expected one archive per selected architecture")
    for arch, archive in zip(args.architectures, args.archives, strict=True):
        children += platform_children(layout, archive, arch)
    content = json.dumps({"schemaVersion": 2, "mediaType": INDEX, "manifests": children,
                          "annotations": {"org.opencontainers.image.version": args.tag}},
                         separators=(",", ":")).encode()
    index = digest(content)
    (layout / "blobs" / "sha256" / index.removeprefix("sha256:")).write_bytes(content)
    (layout / "oci-layout").write_text('{"imageLayoutVersion":"1.0.0"}')
    (layout / "index.json").write_text(json.dumps({
        "schemaVersion": 2, "mediaType": INDEX,
        "manifests": [{"mediaType": INDEX, "digest": index, "size": len(content),
                       "annotations": {"org.opencontainers.image.ref.name": args.tag}}]}))
    print(index)


def referrers(args):
    found = json.loads(Path(args.discovered).read_text()).get("referrers") or []
    seen = sorted((r.get("artifactType"), r.get("annotations", {}).get(PLATFORM)) for r in found)
    expected = sorted((kind, f"linux/{arch}") for kind in (NOTICES_TYPE, TRIVY_TYPE) for arch in args.architectures)
    if args.missing:
        for kind, platform in expected:
            if (kind, platform) not in seen:
                print(kind, platform.removeprefix("linux/"))
        return
    if seen != expected:
        fail(f"expected referrers {expected}, found {seen}")


def named(node):
    """Every {path, digest} object a manifest names, as the Registry collects them."""
    if isinstance(node, list):
        return [found for item in node for found in named(item)]
    if isinstance(node, dict):
        found = [node] if isinstance(node.get("path"), str) and isinstance(node.get("digest"), str) else []
        return found + [item for value in node.values() for item in named(value)]
    return []


def references(node):
    """Every blob digest a manifest names by {path, digest}."""
    return [item["digest"] for item in named(node)]


def package(args):
    manifest_bytes = Path(args.manifest).read_bytes()
    manifest = json.loads(manifest_bytes)
    out = Path(args.out)
    if out.exists():
        fail(f"{out} already exists")
    out.mkdir(parents=True)
    paths = {}
    for item in named(manifest):
        if paths.setdefault(item["path"], item["digest"]) != item["digest"]:
            fail(f"{item['path']} is named with two digests")
    for path, wanted in paths.items():
        content = (Path(args.blobs) / wanted.removeprefix("sha256:")).read_bytes()
        if digest(content) != wanted:
            fail(f"the staged blob of {path} does not match its digest")
        target = out / path.lstrip("/")
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(content)
    (out / "manifest.json").write_bytes(manifest_bytes)
    print(f"PASS packaged {manifest['id']} {manifest['version']}: the manifest and {len(paths)} files")


FRONTEND_NOTICES = ("LICENSE", "NOTICE", "THIRD-PARTY-NOTICES.txt", "components.cdx.json", "components.spdx.json")


def verify_frontend(directory):
    """Require the same licensed npm versions in the Vite inventory and the published SPDX document."""
    root = Path(directory)
    for name in FRONTEND_NOTICES:
        path = root / name
        if path.is_symlink() or not path.is_file() or not path.stat().st_size:
            fail(f"missing frontend notice file {name}")
    for name in ("LICENSE", "NOTICE"):
        if (root / name).read_bytes() != (Path(__file__).resolve().parents[1] / name).read_bytes():
            fail(f"frontend {name} differs from this release")
    inventory = json.loads((root / "components.cdx.json").read_bytes())["components"]
    spdx = json.loads((root / "components.spdx.json").read_bytes())["packages"]
    expected = sorted((p["purl"], p["name"], p["version"], p["licenses"][0]["expression"]) for p in inventory)
    actual = sorted((ref["referenceLocator"], p["name"], p["versionInfo"], p["licenseDeclared"])
                    for p in spdx for ref in p["externalRefs"] if ref["referenceType"] == "purl")
    if not expected or len(spdx) != len(expected) or actual != expected:
        fail("frontend SPDX differs from the Vite inventory")
    notices = (root / "THIRD-PARTY-NOTICES.txt").read_text(encoding="utf-8")
    # The pinned generator groups identical license texts under one list of users.
    covered = {item for line in notices.splitlines() if line.startswith("Used by: ")
               for item in line.removeprefix("Used by: ").split(", ")}
    for _, name, version, license_id in expected:
        if f"{name} {version}" not in covered or f"  {name} {version}  {license_id}" not in notices:
            fail(f"missing notice for {name} {version}")


def verify(args):
    out = Path(args.package)
    manifest = json.loads((out / "manifest.json").read_text(encoding="utf-8"))
    assets = {a["path"] for a in manifest["frontend"]["assets"]}
    if not all("/" + name in assets for name in FRONTEND_NOTICES):
        fail("release manifest omits frontend notices")
    verify_frontend(out)
    items = named(manifest)
    for item in items:
        target = out / item["path"].lstrip("/")
        if not target.is_file() or digest(target.read_bytes()) != item["digest"]:
            fail(f"{item['path']} is missing or does not match its digest")
    for service in manifest.get("services", []):
        image = service["image"]["digest"]
        if not (image.startswith("sha256:") and len(image) == 71) or set(image[7:]) == {"0"}:
            fail(f"service {service['id']} has no real image digest")
    signature = base64.urlsafe_b64decode(manifest["integrity"]["signature"] + "==")
    with tempfile.TemporaryDirectory() as work:
        payload, sigfile = Path(work, "payload"), Path(work, "signature")
        payload.write_bytes(canonical(manifest))
        sigfile.write_bytes(signature)
        result = subprocess.run(["openssl", "pkeyutl", "-verify", "-rawin", "-pubin", "-inkey", args.public_key,
                                 "-in", payload, "-sigfile", sigfile], capture_output=True)
    if result.returncode != 0 or len(signature) != 64:
        fail("the manifest signature does not verify with this public key")
    print(f"PASS verified {manifest['id']} {manifest['version']}: signature and {len(items)} file digests")


def public_key(key):
    return b64url(openssl("pkey", "-in", key, "-pubout", "-outform", "DER")[-32:])


def stored(site, wanted):
    path = Path(site) / "blobs" / "sha256" / wanted.removeprefix("sha256:")
    if not path.is_file() or digest(path.read_bytes()) != wanted:
        fail(f"{wanted} is missing from the source tree or does not match its digest")
    return path


def store(site, content):
    directory = Path(site) / "blobs" / "sha256"
    directory.mkdir(parents=True, exist_ok=True)
    (directory / digest(content).removeprefix("sha256:")).write_bytes(content)
    return {"digest": digest(content), "size": len(content)}


def version_blobs(site, version):
    """The package files of one listed version: its manifest, every file it names and its frontend assets."""
    manifest = stored(site, version["manifest"]["digest"]).read_bytes()
    return [version["manifest"]["digest"], *references(json.loads(manifest)),
            *(asset["digest"] for asset in version["frontend"])]


def verified(previous, index_key):
    """The earlier tree's index, whose signature must verify with this index key."""
    document = json.loads((Path(previous) / "index.json").read_text(encoding="utf-8"))
    if document["signingKey"]["publicKey"] != public_key(index_key):
        fail("the published index was signed with another index key; see "
             "https://github.com/fuzzypeanut/fuzzypeanut/blob/main/docs/release-keys.md")
    signature = document["integrity"]["signature"]
    with tempfile.TemporaryDirectory() as work:
        Path(work, "payload").write_bytes(canonical(document))
        Path(work, "signature").write_bytes(base64.urlsafe_b64decode(signature + "=="))
        Path(work, "public.pem").write_bytes(openssl("pkey", "-in", index_key, "-pubout"))
        openssl("pkeyutl", "-verify", "-rawin", "-pubin", "-inkey", Path(work, "public.pem"),
                "-in", Path(work, "payload"), "-sigfile", Path(work, "signature"))
    return document


def sign(document, index_key, site, serial, days):
    now = datetime.now(timezone.utc).replace(microsecond=0)
    document["source"].update(serial=serial, generatedAt=now.strftime(STAMP),
                              expiresAt=(now + timedelta(days=days)).strftime(STAMP))
    document["signingKey"]["publicKey"] = public_key(index_key)
    document["integrity"] = {}
    with tempfile.NamedTemporaryFile() as payload:
        payload.write(canonical(document))
        payload.flush()
        signature = openssl("pkeyutl", "-sign", "-rawin", "-inkey", index_key, "-in", payload.name)
    document["integrity"]["signature"] = b64url(signature)
    (Path(site) / "index.json").write_text(json.dumps(document, ensure_ascii=False, separators=(",", ":")),
                                           encoding="utf-8")
    print(f"PASS signed the source index: serial {serial}, "
          f"{sum(len(plugin['versions']) for plugin in document['plugins'])} versions, expires in {days} days")


def carried(previous, index_key, site, serial):
    """The previous tree's index and package files, copied into site; its serial must be lower than serial."""
    document = verified(previous, index_key)
    if serial <= document["source"]["serial"]:
        fail(f"serial {serial} does not exceed the published serial {document['source']['serial']}")
    for plugin in document["plugins"]:
        for version in plugin["versions"]:
            if not version["revoked"]:
                for wanted in version_blobs(previous, version):
                    store(site, stored(previous, wanted).read_bytes())
    return document


def source(args):
    site = Path(args.site)
    if site.exists():
        fail(f"{site} already exists")
    site.mkdir(parents=True)
    package = Path(args.package)
    manifest_bytes = (package / "manifest.json").read_bytes()
    manifest = json.loads(manifest_bytes)
    if args.previous:
        document = carried(args.previous, args.index_key, site, args.serial)
    else:
        document = {"schemaVersion": "1.0.0", "source": {"name": args.name},
                    "signingKey": {"keyId": manifest["publisher"] + ".index"}, "hosts": [], "plugins": [],
                    "integrity": {}}
    document["hosts"] = sorted(set(args.host))
    if len(manifest["services"]) != 1:
        fail("one service image per plugin; extend release.py when you add services")
    service = manifest["services"][0]
    layout = Path(args.layout)
    top, = json.loads((layout / "index.json").read_text())["manifests"]
    if top["digest"] != service["image"]["digest"]:
        fail("the manifest does not name the staged image index")
    children = json.loads(blob(layout, top))["manifests"]
    platforms = {child["platform"]["architecture"]: child["digest"] for child in children
                 if child.get("platform", {}).get("os") == "linux"}
    if set(platforms) != set(args.architectures):
        fail("image index platforms do not match the requested release")
    entry = {"version": manifest["version"], "manifest": store(site, manifest_bytes), "revoked": False,
             "images": [{"service": service["id"], "repository": service["image"]["repository"],
                         "index": {"digest": top["digest"], "size": top["size"]}, "platforms": platforms}],
             "frontend": []}
    for wanted in references(manifest):
        path = next((path for path in package.rglob("*") if path.is_file() and digest(path.read_bytes()) == wanted),
                    None)
        if path is None:
            fail(f"the package holds no file with digest {wanted}")
        store(site, path.read_bytes())
    for asset in manifest.get("frontend", {}).get("assets", []):
        entry["frontend"].append({"path": asset["path"], "digest": asset["digest"],
                                  "size": stored(site, asset["digest"]).stat().st_size})
    plugin = next((plugin for plugin in document["plugins"] if plugin["id"] == manifest["id"]), None)
    if plugin is None:
        plugin = {"id": manifest["id"], "publisher": manifest["publisher"], "name": manifest["name"], "versions": []}
        document["plugins"].append(plugin)
    if any(listed["version"] == manifest["version"] for listed in plugin["versions"]):
        fail(f"version {manifest['version']} is already published; a version is never reused")
    plugin["name"] = manifest["name"]
    plugin["versions"] = (plugin["versions"] + [entry])[-VERSIONS:]
    document["plugins"].sort(key=lambda item: item["id"])
    sign(document, args.index_key, site, args.serial, args.days)


def resign(args):
    site = Path(args.site)
    if site.exists():
        fail(f"{site} already exists")
    site.mkdir(parents=True)
    sign(carried(args.previous, args.index_key, site, args.serial), args.index_key, site, args.serial, args.days)


def fetch(args):
    base = args.url if args.url.endswith("/") else args.url + "/"
    if not base.startswith("https://"):
        fail("the source URL must be https://")

    def get(path):
        with urllib.request.urlopen(base + path, timeout=60) as response:
            return response.read()
    try:
        index = get("index.json")
    except urllib.error.HTTPError as error:
        if error.code == 404:
            return
        raise
    target = Path(args.dir)
    target.mkdir(parents=True)
    (target / "index.json").write_bytes(index)
    for plugin in json.loads(index)["plugins"]:
        for version in plugin["versions"]:
            if version["revoked"]:
                continue
            wanted = [version["manifest"]["digest"]]
            store(target, get("blobs/sha256/" + wanted[0].removeprefix("sha256:")))
            for item in version_blobs(target, version)[1:]:
                content = get("blobs/sha256/" + item.removeprefix("sha256:"))
                if digest(content) != item:
                    fail(f"{base} serves {item} with other content")
                store(target, content)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--amd64-only", dest="architectures", action="store_const", const=("amd64",),
                        default=ARCHITECTURES, help="require exactly the AMD64 archive and its evidence")
    commands = parser.add_subparsers(dest="command", required=True)
    command = commands.add_parser("merge")
    command.add_argument("archives", nargs="+")
    for name in ("layout", "tag"):
        command.add_argument(name)
    command = commands.add_parser("referrers")
    command.add_argument("--missing", action="store_true", help="print the missing referrers instead of checking")
    command.add_argument("discovered")
    for name in ("source", "resign"):
        command = commands.add_parser(name)
        command.add_argument("--site", required=True)
        command.add_argument("--serial", required=True, type=int)
        command.add_argument("--index-key", required=True)
        command.add_argument("--days", type=int, default=30)
        if name == "source":
            command.add_argument("--package", required=True)
            command.add_argument("--layout", required=True)
            command.add_argument("--previous")
            command.add_argument("--name", default="plugin")
            command.add_argument("--host", action="append", default=[])
        else:
            command.add_argument("--previous", required=True)
    command = commands.add_parser("package")
    for name in ("--manifest", "--blobs", "--out"):
        command.add_argument(name, required=True)
    command = commands.add_parser("verify")
    for name in ("--package", "--public-key"):
        command.add_argument(name, required=True)
    command = commands.add_parser("fetch")
    command.add_argument("url")
    command.add_argument("dir")
    args = parser.parse_args()
    commands = {"merge": merge, "referrers": referrers, "package": package, "verify": verify, "source": source,
                "resign": resign, "fetch": fetch}
    commands[args.command](args)


if __name__ == "__main__":
    main()
