#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""A local stand-in for `gh api` with the argument shapes the release adapters use.

It answers from `state.json` beside this file and appends every invocation to `calls.jsonl`
there, so that a test counts requests independently of the adapter. It never opens a network
connection. Copy it into a directory of its own, write `state.json` there, and bind the copy by
path and SHA-256.

Supported shapes (anything else is answered 404):

    gh api --hostname HOST --method GET [-H 'Accept: ...'] ENDPOINT [-f key=value]...
    gh api --hostname HOST --method POST --include ENDPOINT -f ref=REF -f inputs[key]=value...

Endpoints: actions/workflows/FILE/runs, actions/runs/ID/attempts/N/jobs, actions/runs/ID/logs,
contents/PATH (raw), releases, releases/ID/assets, releases/assets/ID (octet-stream),
actions/workflows/FILE/dispatches. Listings are paged by `page` and `per_page`, at most
`state.page_size` items per page (default 100); with `--include` a page that is not the last
carries a `Link` header with `rel="next"`, and run and job listings state `total_count`.
`state.repeat` (`jobs`) makes a later page repeat the last item of the page before it in place of
its own first; `state.shift` (`assets`) makes every other reading of the list lack its first
item. A run
with `hidden: true` is not listed yet; with `state.ignore_head_sha` the run listing ignores the
commit it is asked for, as a provider that does not filter would. A dispatch follows the next entry of `dispatch.plan`
(`mode`: accept, lose-reply, drop or refuse, with `retry_after` the seconds a refusal states,
default 5; `write_limit`: how many children after draft creation the simulated job writes
before stopping; `jobs`: the run's jobs; `listed: false`: the run is created hidden).
A publishing dispatch reads the JSON request file and exact uploaded inventory. It creates
the selected destination draft, uploads absent assets and settles `release-publish`.
"""
import base64
import json
import os
import sys

HERE = os.path.dirname(os.path.realpath(__file__))
STATE = os.path.join(HERE, "state.json")
CALLS = os.path.join(HERE, "calls.jsonl")


def load():
    with open(STATE, encoding="utf-8") as f:
        return json.load(f)


def save(state):
    tmp = STATE + ".tmp"
    with open(tmp, "w", encoding="utf-8") as f:
        json.dump(state, f, indent=1, sort_keys=True)
    os.replace(tmp, STATE)


def log(entry):
    with open(CALLS, "a", encoding="utf-8") as f:
        f.write(json.dumps(entry, sort_keys=True) + "\n")


def reply(status, body=b"", include=False, headers=()):
    if include:
        reason = {200: "OK", 204: "No Content", 404: "Not Found", 422: "Unprocessable Entity",
                  503: "Service Unavailable"}.get(status, "Status")
        head = f"HTTP/2.0 {status} {reason}\r\n" + "".join(f"{k}: {v}\r\n" for k, v in headers) + "\r\n"
        sys.stdout.buffer.write(head.encode())
    if isinstance(body, (dict, list)):
        body = json.dumps(body).encode()
    sys.stdout.buffer.write(body)
    sys.stdout.flush()
    if status >= 400:
        sys.stderr.write(f"gh: request failed (HTTP {status})\n")
        sys.exit(1)
    sys.exit(0)


def parse(argv):
    if not argv or argv[0] != "api":
        sys.stderr.write("stand-in implements gh api only\n")
        sys.exit(2)
    args = {"method": None, "host": None, "include": False, "headers": [], "fields": [], "endpoint": None}
    i = 1
    while i < len(argv):
        a = argv[i]
        if a == "--hostname":
            args["host"] = argv[i + 1]
            i += 2
        elif a == "--method":
            args["method"] = argv[i + 1]
            i += 2
        elif a == "--include":
            args["include"] = True
            i += 1
        elif a == "-H":
            args["headers"].append(argv[i + 1])
            i += 2
        elif a == "--input":
            args["input"] = argv[i + 1]
            i += 2
        elif a in ("-f", "-F"):
            key, _, value = argv[i + 1].partition("=")
            args["fields"].append((key, value == "true" if a == "-F" else value))
            i += 2
        elif args["endpoint"] is None and not a.startswith("-"):
            args["endpoint"] = a
            i += 1
        else:
            sys.stderr.write(f"stand-in does not accept {a}\n")
            sys.exit(2)
    if args["method"] is None or args["host"] is None or args["endpoint"] is None:
        sys.stderr.write("name --hostname, --method and the endpoint\n")
        sys.exit(2)
    return args


def paged(state, args, items, key=None, name=None):
    fields = dict(args["fields"])
    page = int(fields.get("page", "1"))
    size = min(int(fields.get("per_page", "30")), int(state.get("page_size", 100)))
    if name is not None and state.get("shift") == name:
        # The list moves between readings: every other reading lacks its first item.
        calls = state.get("shift_calls", 0)
        if page == 1:
            state["shift_calls"] = calls = calls + 1
            save(state)
        if calls % 2 == 1:
            items = items[1:]
    chunk = items[(page - 1) * size:page * size]
    if name is not None and state.get("repeat") == name and page > 1 and chunk:
        # A later page repeats the last item of the page before it in place of its own first.
        chunk = [items[(page - 1) * size - 1]] + chunk[1:]
    headers = []
    if page * size < len(items):
        headers.append(("Link", f'<https://api.example.invalid/{args["endpoint"]}?page={page + 1}>; rel="next"'))
    body = chunk if key is None else {"total_count": len(items), key: chunk}
    reply(200, body, args["include"], headers)


def public_release(r):
    return {k: v for k, v in r.items() if k != "assets"}


def hosted_job(state, inputs, plan, run):
    import hashlib
    releases = state.setdefault("releases", [])
    lines = []
    release_id, asset_id = inputs["bundle"].split("/")
    transfer = next(r for r in releases if str(r["id"]) == release_id and r["draft"])
    assets = {a["name"]: a for a in transfer["assets"]}
    inventory_asset = assets["inventory.json"]
    raw = base64.b64decode(inventory_asset["content_b64"])
    if str(inventory_asset["id"]) != asset_id or hashlib.sha256(raw).hexdigest() != inputs["inventory_sha256"]:
        raise ValueError("the dispatch does not bind the transferred inventory")
    inventory = json.loads(raw)
    if set(assets) != {"inventory.json", *(f["key"] for f in inventory["files"])}:
        raise ValueError("incomplete or extra transfer files")
    for f in inventory["files"]:
        data = base64.b64decode(assets[f["key"]]["content_b64"])
        if len(data) != f["length"] or hashlib.sha256(data).hexdigest() != f["sha256"]:
            raise ValueError("changed transfer file")
    selected = inputs["children"].split(",")
    if inputs.get("draft"):
        draft = next((r for r in releases if str(r["id"]) == inputs["draft"]), None)
        if draft is None:
            run["conclusion"] = "failure"
            return ["draft not found"]
    else:
        fields = next(c for c in inventory["children"] if c["id"] == "release-draft")
        if selected.pop(0) != "release-draft":
            raise ValueError("unselected creation")
        draft = {"id": next_id(state), "tag_name": fields["tag"], "name": fields["title"], "draft": True,
                 "body": fields["notes"] + "\n\nInventory: sha256:" + inputs["inventory_sha256"], "assets": []}
        releases.insert(0, draft)
        lines.append(f"CREATE {inputs['correlation']} release-draft {draft['id']}")
    limit = plan.get("write_limit")
    written = 0
    for child in selected:
        if limit is not None and written >= limit:
            run["conclusion"] = "failure"
            lines.append(f"STOP {inputs['correlation']} {child}")
            break
        lines.append(f"START {inputs['correlation']} {child}")
        if child == "release-publish":
            draft["draft"] = False
        else:
            payload = assets[child.removeprefix("asset:")]
            if not any(a["name"] == payload["name"] for a in draft["assets"]):
                content = base64.b64decode(payload["content_b64"])
                draft["assets"].append({"id": next_id(state), "name": payload["name"], "size": len(content),
                                        "content_b64": payload["content_b64"]})
        lines.append(f"END {inputs['correlation']} {child} written")
        written += 1
    return lines


def next_id(state):
    state["next_id"] = state.get("next_id", 100) + 1
    return state["next_id"]


def dispatch(state, args, owner_repo, workflow):
    fields = dict(args["fields"])
    inputs = {k[len("inputs["):-1]: v for k, v in args["fields"] if k.startswith("inputs[") and k.endswith("]")}
    if "input" in args:
        with open(args["input"], "rb") as stream:
            raw = stream.read()
        fields = json.loads(raw)
        inputs = fields["inputs"]
        log({"request_b64": base64.b64encode(raw).decode()})
    plans = state.setdefault("dispatch", {}).setdefault("plan", [])
    plan = plans.pop(0) if plans else {}
    mode = plan.get("mode", "accept")
    log({"dispatch": {"workflow": workflow, "ref": fields.get("ref"), "inputs": inputs, "mode": mode}})
    if mode == "refuse":
        save(state)
        reply(422, {"message": "refused by the stand-in"}, args["include"],
              [("Retry-After", str(plan.get("retry_after", 5)))])
    if mode == "drop":
        save(state)
        sys.stderr.write("connection reset before the request was sent\n")
        sys.exit(1)
    run = {"id": next_id(state), "run_attempt": 1, "status": "completed", "conclusion": "success",
           "display_title": f"release {inputs.get('correlation', '')}", "head_sha": inputs.get("commit", fields.get("sha", "")),
           "event": "workflow_dispatch", "workflow": workflow,
           "artifacts": plan.get("artifacts", []),
           "jobs": plan.get("jobs", [{"id": 1, "name": "publish", "status": "completed", "conclusion": "success"}])}
    if plan.get("listed") is False:
        run["hidden"] = True
    if "children" in inputs:
        run["log"] = "\n".join(hosted_job(state, inputs, plan, run)) + "\n"
    else:
        run["log"] = f"dispatched {inputs.get('correlation', '')}\n"
        if "head_sha" in plan:
            run["head_sha"] = plan["head_sha"]
    if plan.get("unlist_prior"):
        for prior in state.get("runs", []):
            if prior["workflow"] == workflow and prior["event"] == "workflow_dispatch":
                prior["hidden"] = True
    state.setdefault("runs", []).append(run)
    save(state)
    if mode == "lose-reply":
        sys.stderr.write("connection reset after the request was sent\n")
        sys.exit(1)
    reply(204, b"", args["include"])


def main():
    args = parse(sys.argv[1:])
    log({"argv": sys.argv[1:]})
    state = load()
    include = args["include"]
    if args["host"] != state["host"]:
        reply(404, {"message": "unknown host"}, include)
    upload_host = f"https://uploads.{state['host']}/"
    endpoint = args["endpoint"].removeprefix(upload_host)
    path, _, name = endpoint.partition("?name=")
    parts = path.split("/")
    if path == f"repos/{state['repository']}" and args["method"] == "GET":
        reply(200, {"permissions": {"push": not state.get("no_draft_access", False)},
                    "visibility": state.get("visibility", "public")}, include)
    if parts[:1] != ["repos"] or len(parts) < 4 or "/".join(parts[1:3]) != state["repository"]:
        reply(404, {"message": "Not Found"}, include)
    rest = parts[3:]
    fields = dict(args["fields"])
    method = args["method"]
    if method == "GET" and state.get("fail_reads"):
        reply(503, {"message": "unavailable"}, include)
    runs = state.setdefault("runs", [])
    releases = state.setdefault("releases", [])
    if method == "POST" and rest == ["releases"] and fields.get("draft") is True:
        release = {**fields, "id": next_id(state), "assets": []}
        releases.append(release)
        save(state)
        if state.get("lose_creation_reply"):
            sys.exit(1)
        reply(201, public_release(release), include)
    if len(rest) >= 2 and rest[0] == "releases" and rest[1].isdigit():
        release = next((r for r in releases if str(r["id"]) == rest[1]), None)
        if release is None:
            reply(404, {"message": "Not Found"}, include)
        if len(rest) == 2 and method == "GET":
            reply(200, public_release(release), include)
        if len(rest) == 2 and method == "DELETE":
            releases.remove(release)
            save(state)
            reply(204, include=include)
        if (method == "POST" and args["endpoint"].startswith(upload_host)
                and rest[2:] == ["assets"] and name and release["draft"]):
            with open(args["input"], "rb") as stream:
                body = stream.read()
            asset = {"id": next_id(state), "name": name.replace("%2B", "+"), "size": len(body),
                     "content_b64": base64.b64encode(body).decode(), "state": "uploaded"}
            release["assets"].append(asset)
            save(state)
            reply(201, {"id": asset["id"]}, include)
    if method == "GET" and len(rest) == 4 and rest[:2] == ["actions", "workflows"] and rest[3] == "runs":
        found = [{k: v for k, v in r.items() if k not in ("jobs", "log", "workflow", "hidden")}
                 for r in runs if r["workflow"] == rest[2] and not r.get("hidden")
                 and (state.get("ignore_head_sha") or r["head_sha"] == fields.get("head_sha"))]
        paged(state, args, found, "workflow_runs")
    if method == "GET" and len(rest) == 6 and rest[:2] == ["actions", "runs"] and rest[3] == "attempts" and rest[5] == "jobs":
        run = next((r for r in runs if str(r["id"]) == rest[2]), None)
        if run is None:
            reply(404, {"message": "Not Found"}, include)
        paged(state, args, run["jobs"], "jobs", "jobs")
    if method == "GET" and len(rest) == 4 and rest[:2] == ["actions", "runs"] and rest[3] == "logs":
        run = next((r for r in runs if str(r["id"]) == rest[2]), None)
        if run is None:
            reply(404, {"message": "Not Found"}, include)
        reply(200, run.get("log", "").encode(), include)
    if method == "GET" and rest[:1] == ["contents"]:
        files = state.get("files", {}).get(fields.get("ref", ""), {})
        path = "/".join(rest[1:])
        if path not in files:
            reply(404, {"message": "Not Found"}, include)
        reply(200, files[path].encode(), include)
    if method == "GET" and rest == ["releases"]:
        paged(state, args, [public_release(r) for r in releases])
    if method == "GET" and len(rest) == 3 and rest[0] == "releases" and rest[2] == "assets":
        if state.get("count_downloads"):
            state["download_count"] = state.get("download_count", 0) + 1
            save(state)
        release = next((r for r in releases if str(r["id"]) == rest[1]), None)
        if release is None:
            reply(404, {"message": "Not Found"}, include)
        paged(state, args, [{**{k: v for k, v in a.items() if k != "content_b64"},
                             "download_count": state.get("download_count", 0)} for a in release["assets"]],
              None, "assets")
    if method == "GET" and len(rest) == 3 and rest[:2] == ["releases", "assets"]:
        for release in releases:
            for asset in release["assets"]:
                if str(asset["id"]) == rest[2]:
                    if "Accept: application/octet-stream" not in args["headers"]:
                        reply(200, {k: v for k, v in asset.items() if k != "content_b64"}, include)
                    reply(200, base64.b64decode(asset["content_b64"]), include)
        reply(404, {"message": "Not Found"}, include)
    if method == "GET" and len(rest) == 4 and rest[:2] == ["actions", "runs"] and rest[3] == "artifacts":
        run = next(r for r in runs if str(r["id"]) == rest[2])
        paged(state, args, run.get("artifacts", []), "artifacts")
    if method == "POST" and len(rest) == 4 and rest[:2] == ["actions", "workflows"] and rest[3] == "dispatches":
        dispatch(state, args, state["repository"], rest[2])
    reply(404, {"message": "Not Found"}, include)


if __name__ == "__main__":
    main()
