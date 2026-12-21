#!/usr/bin/env python3
"""Serve one source's recorded API responses (routes.json in the given folder), the same way
server/tests/imports.rs does, for Mac evidence runs. Listens on an ephemeral 127.0.0.1 port and
writes it to PORT_FILE; never calls out.

    python3 -I standin.py <fixture dir> <port file>
"""
import http.server
import json
import os
import sys
import urllib.parse

DIR, PORT_FILE = sys.argv[1], sys.argv[2]
ROUTES = json.load(open(os.path.join(DIR, "routes.json")))


class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def handle_any(self, method):
        url = urllib.parse.urlsplit(self.path)
        length = int(self.headers.get("content-length") or 0)
        body = self.rfile.read(length).decode("utf-8", "replace") if length else ""
        auth = self.headers.get("authorization") or ""
        base = "http://%s:%d" % self.server.server_address
        for r in ROUTES:
            if r["method"] != method or r["path"] != url.path:
                continue
            if "match" in r and r["match"] not in url.query and r["match"] not in body:
                continue
            if "match_also" in r and r["match_also"] not in url.query and r["match_also"] not in body:
                continue
            if "auth" in r and not auth.startswith(r["auth"]):
                return self.reply(401, b"bad credentials", "text/plain")
            if "header" in r:
                k, v = r["header"].split(": ", 1)
                if self.headers.get(k) != v:
                    return self.reply(401, b"bad token", "text/plain")
            data = open(os.path.join(DIR, r["file"]), "rb").read()
            ct = r.get("content_type", "application/json")
            if ct == "application/json":
                data = data.decode().replace("{BASE}", base).encode()
            return self.reply(200, data, ct)
        self.reply(404, ("no recorded response for %s %s" % (method, url.path)).encode(), "text/plain")

    def reply(self, status, data, ct):
        self.send_response(status)
        self.send_header("content-type", ct)
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        self.handle_any("GET")

    def do_POST(self):
        self.handle_any("POST")


server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
with open(PORT_FILE, "w") as f:
    f.write(str(server.server_address[1]))
server.serve_forever()
