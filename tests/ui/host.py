"""Disposable mount host for browser verification of the Files module.

It serves a page with the Shell's Content-Security-Policy and workspace structure, mounts the built
signed-entry bundle through the same mount-context contract, and forwards module API requests to the real
Files service with synthetic Authorization proofs. It is a test fixture, not the signed Shell."""
import base64
import hashlib
import http.server
import itertools
import json
import ssl
import sys
from pathlib import Path
from urllib.error import HTTPError
from urllib.request import Request, urlopen

sys.path.insert(0, "/tests")
import files  # noqa: E402

ROUTE = "/api/v1/plugins/org.fuzzypeanut.files"
SHELL_CSP = "default-src 'self'; media-src 'self' blob:; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'"
DIST = Path("/dist")
DESIGN = Path("/design-system/src")
HERE = Path(__file__).parent
PROVIDERS = []
# Test-only: which synthetic member the fixture signs requests for.
ACTING = {"actor": None}

# ---- TEST FIXTURE ONLY: an in-memory provider of the common Office resources interface ------------------------
# (contracts/capabilities/office-resources.openapi.json) standing in for Documents until the real provider exists.
# Spreadsheets is bound but always unavailable, to exercise the consumer's failure handling. Never shipped.
OFFICE = "/api/v1/plugins/org.fuzzypeanut.documents"
UNAVAILABLE = "/api/v1/plugins/org.fuzzypeanut.spreadsheets"
CHUNK = 4 * 1024 * 1024 - 64 * 1024
FIXTURE = {"resources": {"doc-1": {"title": "Budget notes", "content": b"Budget notes body", "updatedAt": "2026-12-01T10:00:00Z"}},
           "imports": {}, "exports": {}}
DOCUMENTS = itertools.count(2)
TRANSFERS = itertools.count(1)

def office_item(rid):
    doc = FIXTURE["resources"][rid]
    return {"reference": {"provider": "org.fuzzypeanut.documents", "organization": "org-first", "id": rid, "revision": None},
            "title": doc["title"], "kind": "document", "updatedAt": doc["updatedAt"], "access": "owner", "open": f"/document/{rid}"}

def office(method, path, query, body):
    """(status, json) for one fixture request."""
    if path == "/resources" and method == "GET":
        q = query.get("q", "").lower()
        return 200, {"items": [office_item(r) for r, d in FIXTURE["resources"].items() if q in d["title"].lower()], "nextCursor": None}
    if path == "/resources" and method == "POST":
        rid = f"doc-{next(DOCUMENTS)}"
        FIXTURE["resources"][rid] = {"title": json.loads(body)["title"], "content": b"", "updatedAt": "2026-12-07T12:00:00Z"}
        return 201, office_item(rid)
    if path == "/resources/resolve":
        return (200, office_item(query["id"])) if query.get("id") in FIXTURE["resources"] else (404, {"code": "NOT_FOUND"})
    if path == "/resources/formats":
        text = {"contentType": "text/plain", "extension": ".txt", "maxBytes": 1048576}
        return 200, {"import": [text], "export": [text]}
    if path == "/imports" and method == "POST":
        request = json.loads(body)
        if not request["name"].lower().endswith(".txt"): return 415, {"code": "UNSUPPORTED_FORMAT"}
        tid = f"import-{next(TRANSFERS)}"
        FIXTURE["imports"][tid] = {"title": request.get("title") or request["name"], "size": request["size"], "data": b""}
        return 201, {"id": tid, "name": request["name"], "size": request["size"], "received": 0, "chunkSize": CHUNK, "expiresAt": "2026-12-08T12:00:00Z"}
    if path == "/import" and method == "PUT":
        upload = FIXTURE["imports"][query["id"]]
        if int(query["offset"]) != len(upload["data"]): return 409, {"code": "OFFSET_MISMATCH"}
        if hashlib.sha256(body).hexdigest() != query["sha256"]: return 422, {"code": "CHECKSUM_MISMATCH"}
        upload["data"] += body
        return 200, {"received": len(upload["data"])}
    if path == "/import/complete":
        upload = FIXTURE["imports"].pop(query["id"])
        rid = f"doc-{next(DOCUMENTS)}"
        FIXTURE["resources"][rid] = {"title": upload["title"], "content": upload["data"], "updatedAt": "2026-12-07T12:00:00Z"}
        return 201, office_item(rid)
    if path == "/exports":
        request = json.loads(body)
        doc = FIXTURE["resources"].get(request["id"])
        if not doc: return 404, {"code": "NOT_FOUND"}
        if doc["title"] == "Discussed": return 409, {"code": "EXPORT_UNSUPPORTED", "message": "Provider text"}
        eid = f"00000000-0000-4000-8000-{next(TRANSFERS):012d}"
        FIXTURE["exports"][eid] = doc["content"]
        return 201, {"id": eid, "name": doc["title"] + ".txt", "contentType": "text/plain", "size": len(doc["content"]),
                     "chunks": 1 if doc["content"] else 0, "sha256": hashlib.sha256(doc["content"]).hexdigest(), "expiresAt": "2026-12-07T13:00:00Z"}
    if path == "/export/chunk":
        data = FIXTURE["exports"][query["id"]]
        return 200, {"seq": 0, "chunks": 1, "size": len(data), "data": base64.b64encode(data).decode()}
    return 404, {"code": "NOT_FOUND"}

PAGE = """<!doctype html><html lang="en" data-theme="light" data-density="standard"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1"><title>Files · FuzzyPeanut fixture host</title>
<link rel="stylesheet" href="/tokens.css"></head><body>
<header class="fp-topbar"><span class="fp-brand">FuzzyPeanut</span><span class="fp-topbar-context">Mount-host fixture</span></header>
<div class="fp-workspace"><nav class="fp-sidebar" aria-label="Workspace"><span class="fp-nav-item" aria-current="page">Files</span></nav>
<main class="fp-main fp-application-main" id="main"><section class="fp-app-workspace" aria-label="Files"><div class="fp-app-root"><div class="fp-app-host"></div></div></section></main></div>
<script type="module" src="/host.js"></script></body></html>"""

def tls():
    context = ssl.create_default_context(cafile=str(files.root / "ca.crt"))
    context.load_cert_chain(files.root / "tls.crt", files.root / "tls.key")
    return context

class Host(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def reply(self, status, body, content_type, extra=None):
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.send_header("X-Content-Type-Options", "nosniff")
        self.send_header("Content-Security-Policy", SHELL_CSP)
        for key, value in (extra or {}).items():
            self.send_header(key, value)
        self.end_headers()
        self.wfile.write(body)

    def static(self):
        files = {"/": (PAGE.encode(), "text/html; charset=utf-8"),
                 "/host.js": ((HERE / "host.js").read_bytes(), "text/javascript; charset=utf-8"),
                 "/main.js": ((DIST / "main.js").read_bytes(), "text/javascript; charset=utf-8"),
                 "/tokens.css": ((DESIGN / "tokens.css").read_bytes(), "text/css; charset=utf-8"),
                 "/workspace.css": ((DESIGN / "workspace.css").read_bytes(), "text/css; charset=utf-8"),
                 "/public.css": ((DESIGN / "public.css").read_bytes(), "text/css; charset=utf-8"),
                 "/providers.json": (json.dumps(PROVIDERS).encode(), "application/json")}
        path = self.path.split("?")[0]
        if path in files:
            self.reply(200, *files[path])
            return True
        return False

    def proxy(self):
        if self.headers.get("X-FP-Organization") != "org-first":
            self.reply(400, b'{"code":"INVALID_REQUEST"}', "application/json")
            return
        length = int(self.headers.get("Content-Length") or 0)
        body = self.rfile.read(length) if length else None
        # As the Gateway resolves the longest registered prefix: the administration route is nested under the workspace.
        admin = self.path.startswith(ROUTE + "/admin/") or self.path.split("?")[0] == ROUTE + "/admin"
        headers = {"Authorization": "Bearer " + files.token("org-first", ACTING["actor"] or files.alice, admin)}
        for name in ("Content-Type", "If-Match"):
            if self.headers.get(name):
                headers[name] = self.headers[name]
        target = "https://client:8080" + self.path
        try:
            answer = urlopen(Request(target, method=self.command, headers=headers, data=body), context=tls(), timeout=300)
        except HTTPError as error:
            answer = error
        with answer:
            data = answer.read()
            extra = {"ETag": answer.headers["ETag"]} if answer.headers.get("ETag") else {}
            self.reply(answer.status, data, answer.headers.get("Content-Type", "application/json"), extra)

    def office(self):
        from urllib.parse import parse_qsl, urlsplit
        url = urlsplit(self.path)
        length = int(self.headers.get("Content-Length") or 0)
        body = self.rfile.read(length) if length else b""
        if self.headers.get("X-FP-Organization") != "org-first" or (self.command != "GET" and self.headers.get("Origin") != "http://localhost:8080"):
            status, answer = 400, {"code": "INVALID_REQUEST"}
        elif url.path.startswith(UNAVAILABLE):
            status, answer = 503, {"code": "SPREADSHEETS_UNAVAILABLE"}
        else:
            status, answer = office(self.command, url.path[len(OFFICE):], dict(parse_qsl(url.query)), body)
        self.reply(status, json.dumps(answer).encode(), "application/json")

    def do_GET(self):
        if self.path.startswith(OFFICE + "/") or self.path.startswith(UNAVAILABLE + "/"):
            self.office()
        elif self.path == "/fixture/office":
            state = {rid: {"title": d["title"], "content": d["content"].decode()} for rid, d in FIXTURE["resources"].items()}
            self.reply(200, json.dumps(state).encode(), "application/json")
        elif self.path.startswith(ROUTE + "/"):
            self.proxy()
        elif not self.static():
            self.reply(404, b"not found", "text/plain")

    def do_POST(self):
        if self.path == "/fixture/actor":
            length = int(self.headers.get("Content-Length") or 0)
            ACTING["actor"] = json.loads(self.rfile.read(length) or b"{}").get("actor")
            self.reply(204, b"", "text/plain")
        elif self.path == "/fixture/office/delete":
            length = int(self.headers.get("Content-Length") or 0)
            FIXTURE["resources"].pop(json.loads(self.rfile.read(length))["id"], None)
            self.reply(204, b"", "text/plain")
        elif self.path.startswith(OFFICE + "/") or self.path.startswith(UNAVAILABLE + "/"):
            self.office()
        elif self.path == "/fixture/providers":
            length = int(self.headers.get("Content-Length") or 0)
            PROVIDERS[:] = json.loads(self.rfile.read(length) or b"[]")
            self.reply(204, b"", "text/plain")
        else:
            self.proxy()

    def do_PUT(self):
        if self.path.startswith(OFFICE + "/") or self.path.startswith(UNAVAILABLE + "/"):
            self.office()
        else:
            self.proxy()

    do_DELETE = do_PUT

http.server.ThreadingHTTPServer(("0.0.0.0", 8080), Host).serve_forever()
