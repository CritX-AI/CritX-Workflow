"""Check middle-round lineage in Chromium against the shipping dashboard assets.

Run: python3 crates/critx-dash/src/release/tests/lineage.py OUTPUT_DIRECTORY
"""

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import re
import subprocess
import sys
from tempfile import TemporaryDirectory
from threading import Thread
from urllib.parse import urlsplit

assets = Path(__file__).resolve().parents[3] / "assets"
output = Path(sys.argv[1]).resolve()
output.mkdir(parents=True, exist_ok=True)
earlier = "Earlier round A, step push: Applied by this round."
forward = "Current link: followed by C."
page = {
    "rows": [],
    "release": {
        "state": "retired", "status": "Retired: B", "steps": [],
        "preparation": "Prepared.", "may_still_arrive": {},
        "summary": {"done": [], "done_steps": [], "held": [], "next": []},
        "lineage": [f"Follows A at final head sha256:{'a' * 64}.", earlier, forward],
    },
}
responses = {
    "/": ("text/html", (assets / "index.html").read_bytes()),
    "/assets/style.css": ("text/css", (assets / "style.css").read_bytes()),
    "/assets/main.mjs": ("text/javascript", (assets / "main.mjs").read_bytes()),
    "/api/runs/B": ("application/json", json.dumps(page).encode()),
}


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        response = responses.get(urlsplit(self.path).path)
        if response is None:
            self.send_error(404)
            return
        content_type, body = response
        self.send_response(200)
        self.send_header("Content-Type", content_type)
        self.end_headers()
        self.wfile.write(body)


with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
    thread = Thread(target=server.serve_forever)
    thread.start()
    try:
        for width, height in [(1440, 900), (390, 844)]:
            with TemporaryDirectory(dir=output) as profile:
                rendered = subprocess.run(
                    ["chromium", "--headless", "--disable-background-networking",
                     "--disable-component-update", "--disable-sync", "--no-first-run",
                     "--virtual-time-budget=2000", f"--user-data-dir={profile}",
                     f"--window-size={width},{height}", "--dump-dom",
                     f"--screenshot={output / f'lineage-{width}.png'}",
                     f"http://127.0.0.1:{server.server_port}/?run=B"],
                    stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=30, check=True,
                ).stdout
            assert f"<p>{forward}</p><details>" in rendered, rendered
            history = re.search(r"<details><summary>Earlier delivery</summary>(.*?)</details>", rendered)
            assert history and earlier in history[1] and forward not in history[1], rendered
            print(f"{width}px: current link visible, earlier delivery collapsed")
    finally:
        server.shutdown()
        thread.join()
