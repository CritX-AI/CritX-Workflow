#!/usr/bin/env python3
"""A package registry stand-in on the loopback interface, for tests only.

It serves a sparse index, an upload endpoint, downloads, an owners list and an
answer for one version apart from the index (GET /api/v1/crates/NAME/VERSION:
200 for a stored version, also while the index lags, else 404). It never
replaces a version: a second upload of a version is refused and changes
nothing. A test steers it through /_control/ and counts the requests it
received in requests.log, independently of the adapter that sends them; every
upload body it received is kept as bodies/N in the order received.

Modes (POST /_control/mode with a JSON object):
  "upload": "normal" | "429-once" | "lose-reply-once"
      429-once: the next upload is refused before admission with Retry-After.
      lose-reply-once: the next upload is stored, then the connection is closed
      without a reply.
  "lag": true | false
      true: stored versions stay out of the index until lag is set false.
  "retry_after": seconds stated with a 429 (default 2).

Usage: registry.py ROOT PORT_FILE [OWNER]
"""
import hashlib
import json
import os
import struct
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

ROOT = sys.argv[1]
PORT_FILE = sys.argv[2]
OWNER = sys.argv[3] if len(sys.argv) > 3 else "release-owner"
LOCK = threading.RLock()
STATE = {"upload": "normal", "lag": False, "retry_after": 2}
# name -> list of index rows (dicts) in upload order; visible marks indexed rows.
CRATES = {}


def index_path(name):
    n = name.lower()
    if len(n) == 1:
        return "1/" + n
    if len(n) == 2:
        return "2/" + n
    if len(n) == 3:
        return "3/" + n[0] + "/" + n
    return n[0:2] + "/" + n[2:4] + "/" + n


def log(method, path, status):
    with LOCK, open(os.path.join(ROOT, "requests.log"), "a", encoding="utf-8") as f:
        f.write(json.dumps({"method": method, "path": path, "status": status}) + "\n")


def index_row(meta, cksum):
    deps = []
    for d in meta.get("deps", []):
        row = {
            "name": d.get("explicit_name_in_toml") or d["name"],
            "req": d["version_req"],
            "features": d.get("features", []),
            "optional": d.get("optional", False),
            "default_features": d.get("default_features", True),
            "target": d.get("target"),
            "kind": d.get("kind", "normal"),
        }
        if d.get("explicit_name_in_toml"):
            row["package"] = d["name"]
        deps.append(row)
    return {
        "name": meta["name"],
        "vers": meta["vers"],
        "deps": deps,
        "cksum": cksum,
        "features": meta.get("features", {}),
        "yanked": False,
    }


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        return

    def reply(self, status, body, ctype="application/json", headers=None):
        if isinstance(body, (dict, list)):
            body = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(body)))
        for k, v in (headers or {}).items():
            self.send_header(k, v)
        self.end_headers()
        self.wfile.write(body)
        log(self.command, self.path, status)

    def base(self):
        return "http://127.0.0.1:%d" % self.server.server_address[1]

    def do_GET(self):
        path = self.path.split("?", 1)[0]
        if path == "/index/config.json":
            return self.reply(200, {"dl": self.base() + "/api/v1/crates", "api": self.base()})
        if path.startswith("/index/"):
            name = path.rsplit("/", 1)[-1]
            with LOCK:
                rows = [r for r in CRATES.get(name, []) if r["visible"]]
                if not rows or path != "/index/" + index_path(name):
                    return self.reply(404, b"not found", "text/plain")
                body = "".join(json.dumps(r["row"]) + "\n" for r in rows).encode()
            return self.reply(200, body, "text/plain")
        parts = path.strip("/").split("/")
        if len(parts) == 6 and parts[:3] == ["api", "v1", "crates"] and parts[5] == "download":
            name, vers = parts[3], parts[4]
            with LOCK:
                found = [r for r in CRATES.get(name, []) if r["row"]["vers"] == vers and r["visible"]]
            if not found:
                return self.reply(404, {"errors": [{"detail": "not found"}]})
            with open(found[0]["file"], "rb") as f:
                return self.reply(200, f.read(), "application/gzip")
        if len(parts) == 5 and parts[:3] == ["api", "v1", "crates"] and parts[4] != "owners":
            with LOCK:
                stored = [r for r in CRATES.get(parts[3], []) if r["row"]["vers"] == parts[4]]
            if not stored:
                return self.reply(404, {"errors": [{"detail": "crate version not found"}]})
            return self.reply(200, {"version": {"crate": parts[3], "num": parts[4], "checksum": stored[0]["row"]["cksum"]}})
        if len(parts) == 5 and parts[:3] == ["api", "v1", "crates"] and parts[4] == "owners":
            with LOCK:
                known = parts[3] in CRATES
            if not known:
                return self.reply(404, {"errors": [{"detail": "crate does not exist"}]})
            return self.reply(200, {"users": [{"id": 1, "login": OWNER, "kind": "user"}]})
        return self.reply(404, b"not found", "text/plain")

    def do_PUT(self):
        if self.path != "/api/v1/crates/new":
            return self.reply(404, b"not found", "text/plain")
        length = int(self.headers.get("Content-Length", "0"))
        body = self.rfile.read(length)
        with LOCK:
            os.makedirs(os.path.join(ROOT, "bodies"), exist_ok=True)
            n = len(os.listdir(os.path.join(ROOT, "bodies")))
            with open(os.path.join(ROOT, "bodies", str(n)), "wb") as f:
                f.write(body)
            mode = STATE["upload"]
            if mode != "normal":
                STATE["upload"] = "normal"
        if mode == "429-once":
            return self.reply(
                429,
                {"errors": [{"detail": "You have published too many versions; try again later"}]},
                headers={"Retry-After": str(STATE["retry_after"])},
            )
        try:
            (n,) = struct.unpack("<I", body[:4])
            meta = json.loads(body[4 : 4 + n])
            (m,) = struct.unpack("<I", body[4 + n : 8 + n])
            archive = body[8 + n : 8 + n + m]
            if len(archive) != m or 8 + n + m != len(body):
                raise ValueError("frame length")
        except (ValueError, struct.error, json.JSONDecodeError):
            return self.reply(400, {"errors": [{"detail": "invalid upload frame"}]})
        name, vers = meta["name"], meta["vers"]
        with LOCK:
            if any(r["row"]["vers"] == vers for r in CRATES.get(name, [])):
                duplicate = True
            else:
                duplicate = False
                cksum = hashlib.sha256(archive).hexdigest()
                os.makedirs(os.path.join(ROOT, "crates"), exist_ok=True)
                file = os.path.join(ROOT, "crates", "%s-%s.crate" % (name, vers))
                with open(file, "wb") as f:
                    f.write(archive)
                CRATES.setdefault(name, []).append(
                    {"row": index_row(meta, cksum), "file": file, "visible": not STATE["lag"]}
                )
        if duplicate:
            return self.reply(
                400, {"errors": [{"detail": "crate version `%s` is already uploaded" % vers}]}
            )
        if mode == "lose-reply-once":
            log(self.command, self.path, "lost")
            self.close_connection = True
            self.connection.shutdown(2)
            return None
        return self.reply(200, {"warnings": {"invalid_categories": [], "invalid_badges": [], "other": []}})

    def do_POST(self):
        if self.path != "/_control/mode":
            return self.reply(404, b"not found", "text/plain")
        change = json.loads(self.rfile.read(int(self.headers.get("Content-Length", "0"))))
        with LOCK:
            STATE.update(change)
            if not STATE["lag"]:
                for rows in CRATES.values():
                    for r in rows:
                        r["visible"] = True
        return self.reply(200, STATE)


def main():
    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    tmp = PORT_FILE + ".tmp"
    with open(tmp, "w", encoding="utf-8") as f:
        f.write(str(server.server_address[1]))
    os.replace(tmp, PORT_FILE)
    server.serve_forever()


if __name__ == "__main__":
    main()
