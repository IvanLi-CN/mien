#!/usr/bin/env python3
"""IPv6-only target for the Mien IPv6 egress fixture.

Listens on `[::]` with `IPV6_V6ONLY`, serves a small page with a stylesheet and
a script, and appends one JSON line per page request with the peer address. The
harness reads that log and asserts every page request came from the controlled
Xray node, never from the harness itself.

The health endpoint is deliberately not logged, so a container healthcheck
cannot look like a page request.
"""

import json
import os
import socket
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HITS_FILE = os.environ.get("HITS_FILE", "/hits/hits.jsonl")
SERVE_ROOT = os.environ.get("SERVE_ROOT", "/srv")
PORT = int(os.environ.get("PORT", "8080"))

CONTENT_TYPES = {
    ".html": "text/html; charset=utf-8",
    ".css": "text/css; charset=utf-8",
    ".js": "text/javascript; charset=utf-8",
}


class Server(ThreadingHTTPServer):
    address_family = socket.AF_INET6
    daemon_threads = True
    allow_reuse_address = True

    def server_bind(self):
        # The target must be reachable over IPv6 only; an IPv4-mapped socket
        # would make a direct IPv4 attempt indistinguishable from a proxied one.
        self.socket.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 1)
        super().server_bind()


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def do_GET(self):
        path = self.path.split("?", 1)[0]
        if path == "/__health":
            self.send_body(b"ok\n", "text/plain; charset=utf-8")
            return
        record = {
            "peer": self.client_address[0],
            "path": path,
            "host": self.headers.get("Host", ""),
            "user_agent": self.headers.get("User-Agent", ""),
        }
        with open(HITS_FILE, "a", encoding="utf-8") as hits:
            hits.write(json.dumps(record) + "\n")
            hits.flush()
            os.fsync(hits.fileno())
        name = "page.html" if path in ("/", "/page.html") else path.lstrip("/")
        candidate = os.path.realpath(os.path.join(SERVE_ROOT, name))
        if not candidate.startswith(os.path.realpath(SERVE_ROOT) + os.sep):
            self.send_body(b"not found\n", "text/plain; charset=utf-8", status=404)
            return
        try:
            with open(candidate, "rb") as source:
                body = source.read()
        except OSError:
            self.send_body(b"not found\n", "text/plain; charset=utf-8", status=404)
            return
        content_type = CONTENT_TYPES.get(os.path.splitext(candidate)[1], "application/octet-stream")
        self.send_body(body, content_type)

    def send_body(self, body, content_type, status=200):
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_args):
        # The JSONL file is the only log; the default stderr line adds noise.
        pass


def main():
    os.makedirs(os.path.dirname(HITS_FILE), exist_ok=True)
    open(HITS_FILE, "a", encoding="utf-8").close()
    server = Server(("::", PORT), Handler)
    print(f"target listening=[::]:{PORT} v6only=1 hits={HITS_FILE}", flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()


if __name__ == "__main__":
    sys.exit(main())
