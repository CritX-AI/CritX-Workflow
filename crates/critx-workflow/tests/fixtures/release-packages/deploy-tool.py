#!/usr/bin/env python3
"""Stand-in for the provider's deployment tool, for tests only.

It accepts the two argument shapes the site adapter gives the pinned tool, each
value bound to its option with "=", and sends them to the site stand-in named
by CLOUDFLARE_API_BASE_URL:

  versions upload --name=NAME --tag=TAG --message=MESSAGE --assets=DIR --compatibility-date=DATE
  versions deploy --version-id=ID --percentage=100 --name=NAME --message=MESSAGE --yes

It prints "Worker Version ID: ID" after an upload, as the real tool does, and
"Deployment ID: ID" after a deployment when the provider returns one. Any other
shape exits 2. A transport failure exits 1.
"""
import base64
import json
import os
import sys
import urllib.error
import urllib.request


def options(args):
    out = {}
    for a in args:
        if a == "--yes":
            out["yes"] = True
        elif a.startswith("--") and "=" in a:
            k, v = a[2:].split("=", 1)
            out[k] = v
        else:
            return None
    return out


def post(path, body):
    base = os.environ["CLOUDFLARE_API_BASE_URL"].rstrip("/")
    account = os.environ["CLOUDFLARE_ACCOUNT_ID"]
    req = urllib.request.Request(
        "%s/accounts/%s/%s" % (base, account, path),
        data=json.dumps(body).encode(),
        headers={"Content-Type": "application/json"},
        method="POST",
    )
    with urllib.request.urlopen(req, timeout=30) as r:
        return json.loads(r.read())


def main(argv):
    f = options(argv[2:])
    if f is None:
        return 2
    if argv[:2] == ["versions", "upload"]:
        if set(f) != {"name", "tag", "message", "assets", "compatibility-date"}:
            return 2
        files = {}
        root = f["assets"]
        for d, _, names in os.walk(root):
            for n in names:
                p = os.path.join(d, n)
                with open(p, "rb") as h:
                    files[os.path.relpath(p, root)] = base64.b64encode(h.read()).decode()
        r = post("workers/scripts/%s/versions" % f["name"], {"tag": f["tag"], "message": f["message"], "files": files})
        print("Worker Version ID: %s" % r["result"]["id"])
        return 0
    if argv[:2] == ["versions", "deploy"]:
        if set(f) != {"version-id", "percentage", "name", "message", "yes"} or f["percentage"] != "100":
            return 2
        r = post(
            "workers/scripts/%s/deployments" % f["name"],
            {
                "strategy": "percentage",
                "versions": [{"version_id": f["version-id"], "percentage": 100}],
                "annotations": {"workers/message": f["message"]},
            },
        )
        if r.get("result", {}).get("id"):
            print("Deployment ID: %s" % r["result"]["id"])
        else:
            print("Deployed")
        return 0
    return 2


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except (urllib.error.URLError, ConnectionError, OSError, KeyError, ValueError) as e:
        print("transport failure: %s" % type(e).__name__, file=sys.stderr)
        sys.exit(1)
