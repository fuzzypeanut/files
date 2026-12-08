"""TEST FIXTURE ONLY: the private Identity sharing-account-names projection used by Authorization's recipient broker.

Answers POST /internal/v1/identity/sharing/account-names over TLS with fixed synthetic display names for the requested
account IDs. It checks the request shape, the proof's audience and scope and the body digest it binds; it does not
verify the signature, which the real Identity service does. Never deploy this.
"""
import base64
import hashlib
import json
import ssl
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

NAMES = json.loads(open(sys.argv[1]).read())


def claims(token):
    part = token.split(".")[1]
    return json.loads(base64.urlsafe_b64decode(part + "=" * (-len(part) % 4)))


class Handler(BaseHTTPRequestHandler):
    def do_POST(self):
        body = self.rfile.read(int(self.headers.get("Content-Length", "0")))
        try:
            assert self.path == "/internal/v1/identity/sharing/account-names"
            proof = claims(self.headers["Authorization"].removeprefix("Bearer "))
            assert proof["aud"] == "fp.identity" and proof["scope"] == "identity:project-sharing-account-names"
            digest = base64.urlsafe_b64encode(hashlib.sha256(body).digest()).decode().rstrip("=")
            assert proof["account_command_digest"] == digest
            request = json.loads(body)
            query = (request.get("query") or "").casefold()
            accounts = [dict(id=i, displayName=NAMES[i]) for i in request["accountIds"] if i in NAMES and query in NAMES[i].casefold()]
            payload, status = json.dumps(dict(accounts=accounts)).encode(), 200
        except Exception as error:
            print(f"identity fixture rejected {self.path}: {error!r}", file=sys.stderr, flush=True)
            payload, status = b'{"code":"INVALID_REQUEST"}', 400
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def log_message(self, fmt, *args):
        print("identity fixture " + fmt % args, file=sys.stderr, flush=True)


server = ThreadingHTTPServer(("0.0.0.0", 8443), Handler)
context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain("/tls/tls.crt", "/tls/tls.key")
server.socket = context.wrap_socket(server.socket, server_side=True)
server.serve_forever()
