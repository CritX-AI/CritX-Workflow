#!/usr/bin/env python3
"""A versioned site with an access rule on the loopback interface, for tests only.

API under /client/v4/accounts/ACCOUNT/:
  workers/scripts/NAME/versions          POST  create a version (stand-in body)
  workers/scripts/NAME/versions/ID       GET   a version with its annotations
  workers/scripts/NAME/deployments       GET   deployments, latest first
                                         POST  activate versions by percentage
  access/apps/APP/policies/POLICY        GET   the access rule
                                         PUT   set the access rule
Every other path is the site as an anonymous reader sees it: a closed rule
answers 302 to a login page; an open rule serves the active version's files,
the redirects in its _redirects file and the headers in its _headers file,
and 404 for anything else, including those two files.

Modes (POST /_control/mode with a JSON object):
  "deploy": "normal" | "lose-reply-once"   the next deployment is not applied
                                           and its connection closes unanswered
            | "ack-not-applied-once"       the next deployment is acknowledged
                                           and not applied
            | "ack-no-id-once"             the same, and its answer carries no
                                           deployment identifier
  "api": "normal" | "down"                 API reads answer 500
  "access": "normal" | "429-once"          the next rule change is refused with
                                           Retry-After
  "served": "normal" | "partial" | "wrong-body" | "other-status" | "alternate"
                                           an open site answers content paths
                                           with 206 and half the file, with
                                           200 and other bytes, or with 203
                                           and the file; or every served
                                           request alternates between the
                                           latest and the previous deployment
Control: POST /_control/version {"tag","message","files":{path: base64}} -> id,
POST /_control/latest-version -> the id of the version created last,
POST /_control/activate {"version_id","message"}, POST /_control/access
{"name","decision","include"}. Every request is appended to requests.log.

Usage: site.py ROOT PORT_FILE
"""
import base64
import json
import os
import sys
import threading
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

ROOT = sys.argv[1]
PORT_FILE = sys.argv[2]
LOCK = threading.RLock()
MODE = {"deploy": "normal", "api": "normal", "access": "normal", "served": "normal"}
SERVED = {"count": 0}
LATEST = {"id": None}
VERSIONS = {}
DEPLOYMENTS = []
POLICY = {
    "id": "policy",
    "name": "initial",
    "decision": "allow",
    "include": [{"email": {"email": "owner@example.org"}}],
}


def log(method, path, status, auth=False):
    with LOCK, open(os.path.join(ROOT, "requests.log"), "a", encoding="utf-8") as f:
        f.write(json.dumps({"method": method, "path": path, "status": status, "auth": auth}) + "\n")


def new_version(tag, message, files):
    vid = str(uuid.uuid4())
    LATEST["id"] = vid
    VERSIONS[vid] = {
        "id": vid,
        "number": len(VERSIONS) + 1,
        "annotations": {"workers/tag": tag, "workers/message": message},
        "files": files,
    }
    return vid


def activate(versions, message):
    did = str(uuid.uuid4())
    DEPLOYMENTS.insert(
        0,
        {
            "id": did,
            "source": "api",
            "strategy": "percentage",
            "versions": versions,
            "annotations": {"workers/message": message},
        },
    )
    return did


def active_files():
    if not DEPLOYMENTS:
        return {}
    deployment = DEPLOYMENTS[0]
    if MODE["served"] == "alternate" and len(DEPLOYMENTS) > 1:
        SERVED["count"] += 1
        deployment = DEPLOYMENTS[SERVED["count"] % 2]
    top = max(deployment["versions"], key=lambda v: v["percentage"])
    return VERSIONS[top["version_id"]]["files"]


def rules(text):
    """_redirects: FROM TO STATUS per line. _headers: a path line, then indented Name: value."""
    return [line.split() for line in text.splitlines() if line.strip() and not line.startswith("#")]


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
        credential = any(self.headers.get(h) for h in ("Authorization", "Cookie", "Cf-Access-Token"))
        log(self.command, self.path, status, bool(credential))

    def body(self):
        return json.loads(self.rfile.read(int(self.headers.get("Content-Length", "0"))) or b"{}")

    def api(self):
        parts = self.path.split("?", 1)[0].strip("/").split("/")
        if parts[:3] != ["client", "v4", "accounts"] or len(parts) < 5:
            return None
        return parts[4:]

    def do_GET(self):
        rest = self.api()
        if rest is not None:
            if MODE["api"] == "down":
                return self.reply(500, {"success": False, "errors": [{"message": "unavailable"}]})
            with LOCK:
                if rest[:1] == ["workers"] and rest[-1] == "deployments":
                    return self.reply(200, {"success": True, "result": {"deployments": DEPLOYMENTS}})
                if rest[:1] == ["workers"] and len(rest) == 5 and rest[3] == "versions":
                    v = VERSIONS.get(rest[4])
                    if v is None:
                        return self.reply(404, {"success": False, "errors": [{"message": "no version"}]})
                    shown = {k: v[k] for k in ("id", "number", "annotations")}
                    return self.reply(200, {"success": True, "result": shown})
                if rest[:2] == ["access", "apps"] and len(rest) == 5:
                    return self.reply(200, {"success": True, "result": POLICY})
            return self.reply(404, {"success": False, "errors": [{"message": "unknown"}]})
        return self.serve()

    def serve(self):
        path = self.path.split("?", 1)[0]
        with LOCK:
            closed = POLICY["decision"] != "bypass"
            files = active_files()
        if closed:
            return self.reply(
                302,
                b"",
                "text/plain",
                {"Location": "https://access.invalid/cdn-cgi/access/login?redirect_url=" + path},
            )
        for rule in rules(base64.b64decode(files.get("_redirects", "")).decode()):
            if len(rule) == 3 and rule[0] == path:
                return self.reply(int(rule[2]), b"", "text/plain", {"Location": rule[1]})
        name = path.lstrip("/")
        if name == "" or name.endswith("/"):
            name += "index.html"
        if name in ("_headers", "_redirects") or name not in files:
            return self.reply(404, b"not found", "text/plain")
        extra, current = {}, None
        for line in base64.b64decode(files.get("_headers", "")).decode().splitlines():
            if line and not line[0].isspace():
                current = line.strip()
            elif line.strip() and current == path:
                k, v = line.strip().split(":", 1)
                extra[k.strip()] = v.strip()
        ctype = "text/html" if name.endswith(".html") else "application/octet-stream"
        content = base64.b64decode(files[name])
        if path == "/" and MODE["served"] == "changing-header":
            with LOCK:
                SERVED["count"] += 1
                extra["X-Revision"] = str(SERVED["count"])
        if MODE["served"] == "partial":
            return self.reply(206, content[: len(content) // 2], ctype, extra)
        if MODE["served"] == "wrong-body":
            return self.reply(200, content + b"<!-- other -->", ctype, extra)
        if MODE["served"] == "other-status":
            return self.reply(203, content, ctype, extra)
        return self.reply(200, content, ctype, extra)

    def do_POST(self):
        path = self.path.split("?", 1)[0]
        if path.startswith("/_control/"):
            change = self.body()
            with LOCK:
                if path == "/_control/mode":
                    MODE.update(change)
                    return self.reply(200, MODE)
                if path == "/_control/latest-version":
                    return self.reply(200, {"id": LATEST["id"]})
                if path == "/_control/version":
                    vid = new_version(change.get("tag", ""), change.get("message", ""), change["files"])
                    return self.reply(200, {"id": vid})
                if path == "/_control/activate":
                    did = activate([{"version_id": change["version_id"], "percentage": 100}], change.get("message", ""))
                    return self.reply(200, {"id": did})
                if path == "/_control/access":
                    POLICY.update(change)
                    return self.reply(200, POLICY)
            return self.reply(404, b"not found", "text/plain")
        rest = self.api()
        if rest is None or rest[:1] != ["workers"]:
            return self.reply(404, {"success": False})
        change = self.body()
        if rest[-1] == "versions":
            with LOCK:
                vid = new_version(change.get("tag", ""), change.get("message", ""), change["files"])
            return self.reply(200, {"success": True, "result": {"id": vid}})
        if rest[-1] == "deployments":
            with LOCK:
                mode = MODE["deploy"]
                MODE["deploy"] = "normal"
                if mode == "ack-not-applied-once":
                    return self.reply(200, {"success": True, "result": {"id": "acknowledged"}})
                if mode == "ack-no-id-once":
                    return self.reply(200, {"success": True, "result": {}})
                if mode == "lose-reply-once":
                    log(self.command, self.path, "lost")
                    self.close_connection = True
                    self.connection.shutdown(2)
                    return None
                unknown = [v for v in change["versions"] if v["version_id"] not in VERSIONS]
                if unknown:
                    return self.reply(400, {"success": False, "errors": [{"message": "no version"}]})
                did = activate(change["versions"], change.get("annotations", {}).get("workers/message", ""))
            return self.reply(200, {"success": True, "result": {"id": did}})
        return self.reply(404, {"success": False})

    def do_PUT(self):
        rest = self.api()
        if rest is None or rest[:2] != ["access", "apps"]:
            return self.reply(404, {"success": False})
        change = self.body()
        with LOCK:
            mode = MODE["access"]
            MODE["access"] = "normal"
            if mode == "429-once":
                return self.reply(429, {"success": False, "errors": [{"message": "rate limited"}]}, headers={"Retry-After": "2"})
            POLICY.update({k: change[k] for k in ("name", "decision", "include")})
            shown = dict(POLICY)
        return self.reply(200, {"success": True, "result": shown})


def main():
    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    tmp = PORT_FILE + ".tmp"
    with open(tmp, "w", encoding="utf-8") as f:
        f.write(str(server.server_address[1]))
    os.replace(tmp, PORT_FILE)
    server.serve_forever()


if __name__ == "__main__":
    main()
