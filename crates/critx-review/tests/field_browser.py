"""Run: python3 field_browser.py <Workflow CLI with mutate> <fresh output directory>.
Uses local Chromium + ChromeDriver, the fixture's stdio stub and no Python packages.
"""

import base64
import json
import os
import shutil
import socket
import subprocess
import sys
import time
from contextlib import contextmanager
from pathlib import Path
from urllib.request import Request, urlopen

binary, output = (Path(s).resolve() for s in sys.argv[1:3])
output.mkdir(exist_ok=True, parents=True)


@contextmanager
def studio(root, package=None):
    fixtures = Path(__file__).parent / "fixtures"
    config = output / "config" / "critx-workflow"
    config.mkdir(parents=True, exist_ok=True)
    stub = json.dumps(str((fixtures / "review_studio_agent.py").resolve()))
    (config / "review-agents.toml").write_text(f"[[harnesses]]\nid='fixture'\nadapter='acp'\ncommand='python3'\nargs=['-B',{stub},'generic-field','one ; $HOME','*']\n[[harnesses.models]]\nid='fixture/custom'\nlabel='Fixture'\nefforts=['medium']\ndefault_effort='medium'\n")
    (config / "reviewer.json").write_text(json.dumps({"person":"Editor"}))
    extra = []
    if package:
        (config / "review-agents.toml").write_text(f"[[harnesses]]\nid='agy'\nadapter='agy'\ncommand='python3'\nargs=['-B',{stub},'agy-field','one ; $HOME','*']\n[[harnesses.models]]\nid='gemini-4-neon'\nlabel='Neon'\nefforts=['xhigh']\ndefault_effort='xhigh'\n")
    elif not (root / "review.json").exists():
        for name in ["review.json", "source.json", "draft.md"]:
            shutil.copyfile(fixtures / "field-review" / name, root / name)
        extra = ["--import", "review.json"]
    elif (root / "add-remarks").exists():
        r = json.loads((root / "review.json").read_text())
        r["remarks"] = r["remarks"][:2]
        for i, remark in enumerate(r["remarks"]):
            remark.update(id=f"extra-{i}", text=["Include the signed access receipt.","Cite the calibration certificate."][i])
        (root / "extra.json").write_text(json.dumps(r))
        extra = ["--import", "extra.json"]
    opener=output / "opener"
    opener.mkdir(exist_ok=True)
    (opener / "xdg-open").symlink_to("/bin/true") if not (opener / "xdg-open").exists() else None
    child = subprocess.Popen(
        [binary, "review", *(package or ["draft.md", *extra])], cwd=root,
        env=dict(os.environ, XDG_CONFIG_HOME=str(config.parent), XDG_STATE_HOME=str(output / "state"), PATH=str(opener)+os.pathsep+os.environ["PATH"]),
        stdout=subprocess.PIPE,
        text=True,
    )
    try:
        for line in child.stdout:
            if line.startswith("http://127.0.0.1:"):
                yield line.strip()
                return
        raise AssertionError("Fixture did not open")
    finally:
        child.send_signal(__import__("signal").SIGINT)
        child.wait(timeout=10)
        terminal = child.stdout.read().strip()
        print(terminal)
        if terminal.startswith("Saved revision"):
            export = Path(terminal.splitlines()[0].split(": ", 1)[1])
            if not json.loads(export.read_bytes())["edits"]:
                assert "not written" not in terminal and "holds revision" not in terminal


def session(width, height):
    root = output / f"work-{width}"
    root.mkdir()
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    base = f"http://127.0.0.1:{port}"
    driver = subprocess.Popen(
        ["chromedriver", f"--port={port}"], stdout=subprocess.DEVNULL
    )
    sid = ""

    def wire(method, path, body=None):
        req = Request(
            base + path,
            method=method,
            headers={"Content-Type": "application/json"},
            data=None if body is None else json.dumps(body).encode(),
        )
        with urlopen(req, timeout=20) as response:
            return json.load(response)["value"]

    def call(path, data):
        return wire("POST", "/session/" + sid + path, data)

    def js(script, *args):
        return call("/execute/sync", {"script": script, "args": args})

    def check(expr):
        for _ in range(120):
            if js("return !!(" + expr + ")"):
                return
            time.sleep(0.035)
        raise AssertionError((expr, js("return document.body.innerText.slice(0,2500)")))

    def boxes():
        return js("""const box=n=>{
          if (n.scrollWidth > n.clientWidth + 1) throw Error("Overflow in " + (n.id || n.className));
          const {x,y,width,height}=n.getBoundingClientRect();
          return [x,y,width,height];
        };
        box(document.documentElement);
        const area = {mast:box(document.querySelector('.mast')), workspace:box(document.getElementById('workspace'))};
        const pane = id => box(document.getElementById(id));
        if (innerWidth <= 760) return {...area, paper:pane('paper'), tabs:box(document.querySelector('.phone-tabs')),
          panel:pane(document.querySelector('.desk').dataset.tab)};
        return {...area, ...Object.fromEntries(['queue','paper','inspector','timeline'].map(id=>[id,pane(id)]))};""")

    measurements = []

    def action(label, fn, until="!busy"):
        before = boxes()
        fn()
        check(until)
        after = boxes()
        measurements.append([label, before, after])
        assert before == after == measurements[0][1], (label, before, after)
        panes = [box for key, box in after.items() if key != "workspace"]
        for i, (x, y, w, h) in enumerate(panes):
            assert (
                0 <= x
                and 0 <= y
                and w > 0
                and h > 0
                and x + w <= width + 0.02
                and y + h <= height + 0.02
            )
            for xx, yy, ww, hh in panes[:i]:
                assert (
                    x + w <= xx + 0.02
                    or xx + ww <= x + 0.02
                    or y + h <= yy + 0.02
                    or yy + hh <= y + 0.02
                ), after

    element_id = "element-6066-11e4-a52e-4f735466cecf"

    def click_node(script, *args):
        node = js(script, *args)
        assert node, args
        call("/element/" + node[element_id] + "/click", {})

    def click_selector(selector, until="!busy"):
        action(
            selector,
            lambda: click_node("return document.querySelector(arguments[0])", selector),
            until,
        )

    def click(label, until="!busy", selector="button"):
        action(
            label,
            lambda: click_node(
                "return [...document.querySelectorAll(arguments[1])].find(e=>e.checkVisibility() && e.textContent.trim()===arguments[0])",
                label,
                selector,
            ),
            until,
        )

    def text(selector, value):
        def enter():
            node = js("return document.querySelector(arguments[0])", selector)[
                element_id
            ]
            call(f"/element/{node}/clear", {})
            # Clear alone need not emit input in every driver.
            call(f"/element/{node}/value", {"text": value or "\ue003"})

        action("Enter " + value, enter)

    def choose(selector, value):
        action(
            "Select " + value,
            lambda: js(
                'const n=document.querySelector(arguments[0]);n.value=arguments[1];n.dispatchEvent(new Event("change",{bubbles:true}))',
                selector,
                value,
            ),
        )

    def key(k, ctrl=False):
        keys = {"Enter": "\ue007", "Escape": "\ue00c", "ArrowDown": "\ue015"}
        seq = (["\ue009"] if ctrl else []) + [keys.get(k, k)]
        events = [{"type": "keyDown", "value": v} for v in seq] + [
            {"type": "keyUp", "value": v} for v in reversed(seq)
        ]
        action(
            "Key " + k,
            lambda: call(
                "/actions",
                {"actions": [{"type": "key", "id": "keyboard", "actions": events}]},
            ),
        )

    def pic(name):
        p = output / f"{width}-{name}.png"
        p.write_bytes(base64.b64decode(wire("GET", "/session/" + sid + "/screenshot")))

    def queue():
        if width == 390:
            click_selector('.phone-tabs [data-tab="queue"]')

    def note(n):
        queue()
        click_selector(f'[data-note="field-{n}"]')

    def ask(task, request=""):
        click("Ask agent")
        choose('[aria-label="Agent task"]', task)
        if request:
            text("#inspector textarea", request)
        click(
            "Send request",
            '!waiting && !busy && !document.querySelector("#inspector textarea")',
        )

    try:
        for _ in range(120):
            try:
                wire("GET", "/status")
                break
            except OSError:
                time.sleep(0.05)
        sid = wire(
            "POST",
            "/session",
            {
                "capabilities": {
                    "alwaysMatch": {
                        "browserName": "chrome",
                        "goog:chromeOptions": {
                            "binary": shutil.which("chromium"),
                            "args": [
                                "--headless=new",
                                "--no-sandbox",
                                "--disable-dev-shm-usage",
                                "--disable-background-networking",
                                "--no-first-run",
                                "--user-data-dir=" + str(root / "chrome"),
                            ],
                        },
                    }
                }
            },
        )["sessionId"]
        def viewport():
            call("/goog/cdp/execute", {
                "cmd": "Emulation.setDeviceMetricsOverride",
                "params": {"width": width, "height": height, "deviceScaleFactor": 1, "mobile": False},
            })
        viewport()
        with studio(root) as url:
            call("/url", {"url": url})
            check('document.querySelectorAll(".note").length===25')
            first = wire("GET", "/session/" + sid + "/window")
            second = call("/window/new", {"type": "tab"})["handle"]
            call("/window", {"handle": second})
            viewport()
            call("/url", {"url": url})
            check('!location.hash && document.querySelectorAll(".note").length===25')
            pic("second-tab")
            wire("DELETE", "/session/" + sid + "/window")
            call("/window", {"handle": first})
            js("return document.fonts.ready.then(()=>true)")
            check(
                'document.getElementById("actor-label").textContent.startsWith("Not saved yet")'
            )
            pic("queue")
            note(4)
            check(
                'document.querySelectorAll(".in-range").length>2 && document.querySelectorAll("#blocks mark").length>2'
            )
            pic("section")
            if width == 390:
                click("Next")
                click("Previous")
                check('ui.remark==="field-4"')
            click("Whole document")
            if width == 390:
                click_selector('.phone-tabs [data-tab="inspector"]')
            ask("propose", "Suggest a whole-document replacement")

            def decline_document():
                # Defer the click so WebDriver can inspect and dismiss the native prompt.
                js(
                    'setTimeout(()=>[...document.querySelectorAll("#inspector button")].find(b=>b.textContent==="Apply proposal").click(),0)'
                )
                message = wire("GET", "/session/" + sid + "/alert/text")
                assert (
                    message == "Replace the whole document with the proposed text?"
                ), message
                call("/alert/dismiss", {})

            if not js("return view.mutate"):
                note(1)
                ask("propose", "Use the booked date")
                click("Accept as-is")
                click("Comment")
                text("#inspector textarea", "Confirm the Monday appointment.")
                key("s",True)
                click("Add and save", "!busy && view.saved===1")
                first=Path(js("return view.receipt.path"))
                click("Save","!busy && view.saved===2")
                second=Path(js("return view.receipt.path"))
                a,b=(json.loads(p.read_bytes()) for p in (first,second))
                assert a["revision"]+1==b["revision"] and a["subjects"]==b["subjects"]
                assert a["comments"] and a["dispositions"] and (root/"draft.md").read_bytes()==(Path(__file__).parent/"fixtures/field-review/draft.md").read_bytes()
                pic("annotations-saved")
                call("/url", {"url":"about:blank"})
                return
            action("Decline whole-document replacement", decline_document)
            check('view.documents[0].blocks[0].text.includes("River gauge")')
            note(1)
            check('document.querySelector("#blocks mark").textContent==="Pending"')
            pic("selected")
            check(
                'document.querySelectorAll("#blocks [tabindex=\\"0\\"]").length===0 && document.getElementById("blocks").tabIndex===0'
            )
            action(
                "Focus draft", lambda: js('document.getElementById("blocks").focus()')
            )
            key("ArrowDown")
            key("k")
            key("j")
            note(1)
            click("Keys")
            check('document.querySelector("#inspector").innerText.includes("Ctrl+Y")')
            click("Close")
            click("Agent settings")
            click_selector("#inspector details summary")
            click(
                "Discover models",
                '!!document.querySelector("[aria-label=\\"Discovered models\\"]")',
            )
            click("Cancel")
            click("Ask agent")
            choose('[aria-label="Agent task"]', "explain")
            text("#inspector textarea", "Wait")
            click(
                "Send request", 'waiting && !document.getElementById("workspace").inert'
            )
            note(2)
            click("Cancel request", "!waiting")
            check(
                'ui.remark==="field-2" && !view.remarks.some(n=>n.turn?.remark==="field-1")'
            )
            note(1)
            # The cancelled request remains editable rather than becoming a finding.
            click("Ask agent")
            text("#inspector textarea", "clear")
            action(
                "Clear request",
                lambda: js(
                    'const t=document.querySelector("#inspector textarea"); t.value=""; t.dispatchEvent(new Event("input",{bubbles:true}))'
                ),
            )
            choose('[aria-label="Agent task"]', "explain")
            text("#inspector textarea", "Finish shortly")
            click("Send request", "waiting")
            note(2)
            click("Comment")
            text("#inspector textarea", "Typing ")
            action(
                "Keep focus across the answer",
                lambda: js("window.typingNode=document.activeElement"),
                "!waiting",
            )
            for char in "JKAR":
                key(char)
            check(
                'document.activeElement===window.typingNode && window.typingNode.value==="Typing JKAR" && ui.remark==="field-2" && view.remarks.every(r=>!r.action)'
            )
            pic("typing-answer")
            key("s", True)
            check(
                'document.getElementById("editor-description").textContent.includes("Typing JKAR")'
            )
            check(
                '!document.querySelector("#editor input") && document.querySelectorAll("#editor button").length===4'
            )
            pic("discard-unsent")
            click("Discard and save", "!busy && view.saved===1 && !drafts.size")
            note(1)
            click("Comment")
            text("#inspector textarea", "Confirm the Monday appointment.")
            check('!window.dispatchEvent(new Event("beforeunload",{cancelable:true}))')
            key("s", True)
            check('document.querySelector("#editor").open')
            pic("unsent")
            click("Cancel", '!document.querySelector("#editor").open', "#editor button")
            check(
                'document.querySelector("textarea:focus")?.value==="Confirm the Monday appointment." || document.querySelector("#inspector textarea").value==="Confirm the Monday appointment."'
            )
            key("s", True)
            click("Keep unsent and save", "!busy && view.saved===2")
            check(
                'document.querySelector("#inspector textarea").value==="Confirm the Monday appointment."'
            )
            key("s", True)
            click("Add and save", "!busy && view.saved===3")
            check('document.querySelector("#inspector textarea").value===""')
            key("Escape")
            check('!view.undo && document.getElementById("undo").disabled')
            click("Comment")
            text("#inspector textarea", "Unsaved follow-up.")
            key("Enter", True)
            click("Undo")
            click("Redo")
            note(1)
            click("Reject…")
            text("#inspector textarea", "Not supported by the service log.")
            click("Undo")
            check(
                'document.querySelector("#inspector textarea").value.startsWith("Not supported")'
            )
            click("Redo")
            key("Enter", True)
            check("view.remarks[0].action.reject")
            ask("explain")
            ask("summarise")
            ask("questions")
            ask("propose", "Two lines")
            check(
                'document.querySelector("#inspector").innerText.includes("several lines") && ui.remark==="field-1"'
            )
            ask("propose", "Use the booking")
            check(
                'document.querySelector(".diff del").textContent==="Pending" && document.querySelector(".diff ins").textContent==="Confirmed for Monday"'
            )
            check(
                'document.querySelector("#inspector").innerText.includes("This replaces Rejected by Editor: “Not supported by the service log.”")'
            )
            pic("proposal")
            click("Apply instead of the rejection")
            check('view.remarks[0].action.apply && view.history[0].includes("No")')
            pic("replaced-rejection")
            click("Undo apply (back to Rejected by Editor)")
            check(
                'view.remarks[0].action.reject && !document.querySelector("#inspector .save-receipt")'
            )
            note(2)
            ask("propose", "Use the certificate")
            queue()
            click("Select several")
            check('document.querySelectorAll(".queue-row :checked").length===0')
            click_selector(".queue-row:nth-child(1) input")
            click_selector(".queue-row:nth-child(2) input")
            click("Review selection (2)")
            check('document.querySelectorAll(".diff").length===2')
            check(
                'document.querySelector("#inspector").innerText.includes("1 of 2 already decided")'
            )
            pic("batch")
            click("Apply 2 proposals")
            note(1)
            check(
                'document.querySelector("#inspector").innerText.includes("Undo apply") && ![...document.querySelectorAll("#inspector button")].some(b=>b.textContent==="Reject…")'
            )
            for n in range(3, 13):
                note(n)
                click("Accept as-is")
            note(1)
            click("Revert text to “Pending” (remark becomes undecided)")
            check(
                'view.remarks[0].after==="Pending" && !view.remarks[0].action && view.remarks[1].action.apply && view.remarks.slice(2,12).every(n=>n.action==="accept")'
            )
            check(
                '!document.querySelector("[data-note=field-1] small").textContent.includes("Text changed")'
            )
            pic("reverted-ten-later")
            click("Undo")
            queue()
            choose('[aria-label="Filter remarks"]', "pending")
            queue()
            click("Select several")
            click("Select all 13")
            click("Review selection (13)")
            click("Accept 13 remarks")
            check(
                'document.querySelector(".progress").textContent.startsWith("0 undecided")'
            )
            queue()
            click_selector("#queue details summary")
            click("Reviewed: no findings")
            check(
                'document.querySelector("#inspector").innerText.includes("CERT will still report")'
            )
            pic("judge-open")
            click("Record no findings")
            queue()
            check(
                'document.querySelector(".unit").textContent.includes("no findings, by Editor")'
            )
            click("Change verdict")
            click("Reviewed: has findings")
            click_selector('#inspector input[value="field-10"]')
            click("Record findings")
            check(
                'document.querySelector(".progress").textContent.includes("your finding on draft.md")'
            )
            queue()
            pic("own-blocker")
            click("Change verdict")
            click("Reviewed: no findings")
            click("Record no findings")
            check(
                'view.remarks.some(r=>r.action?.reject?.reason==="Withdrawn: verdict changed to no findings")'
            )
            queue()
            click("Change verdict")
            click("Reviewed: has findings")
            click_selector('#inspector input[type="checkbox"]')
            click("Record findings")
            check("view.unjudged===0")
            check('view.remarks.filter(n=>n.endorsement).at(-1).severity==="info"')
            queue()
            click("Your finding on draft.md · Open finding")
            check('detail.innerText.includes("(whole document)") && !draft.querySelector("mark, .in-range, [aria-current=location]") && ![...detail.querySelectorAll("button")].some(n=>["Ask agent","Edit text"].includes(n.textContent))')
            pic("selected-finding")
            click("Resolve…")
            check('document.querySelector("#inspector form select").options.length===1')
            text("#inspector textarea", "The agreed date is now in the draft.")
            click("Resolve")
            check("view.remarks.filter(n=>n.endorsement).at(-1).closed")
            queue()
            choose('[aria-label="Filter remarks"]', "all")
            note(1)
            check(
                'document.querySelector("#inspector").innerText.includes("was resolved with this change") && ![...detail.querySelectorAll("button")].some(b=>b.textContent.startsWith("Revert text"))'
            )
            pic("dependent-decision")
            click("Save", "!busy && !view.dirty")
            check(
                'document.getElementById("actor-label").textContent.startsWith("All changes saved")'
            )
            original = Path(__file__).parent / "fixtures/field-review/draft.md"
            dest = root / "draft.md"
            assert dest.read_bytes() == original.read_bytes()
            if width == 390:
                click_selector('.phone-tabs [data-tab="inspector"]')
            pic("saved")
            click("Write to draft.md", selector="#inspector button")
            assert (
                dest.read_bytes()
                == Path(js("return view.receipt.subjects[0].blob")).read_bytes()
            )
            check(
                'detail.innerText.includes("draft.md holds revision 4") && ![...detail.querySelectorAll("button")].some(b=>b.textContent==="Write to draft.md")'
            )
            pic("write-accepted")
            call("/url", {"url":"about:blank"})
        with studio(root) as url:
            call("/url", {"url":url})
            check('view?.saved===4 && !view.outside.length && !detail.innerText.includes("changed outside the studio")')
            assert boxes()==measurements[0][1]
            note(2)
            check('view.remarks[1].published_decision')
            pic("revert-and-decide")
            click("Revert text and decide again")
            check('detail.innerText.includes("Decide again. Text returns to “Verified”.") && [...detail.querySelectorAll("button")].some(b=>b.textContent==="Accept, text reverted")')
            pic("choose-revert-decision")
            click("Reject…")
            text("#inspector textarea", "The certificate was not issued.")
            click("Reject")
            check('view.remarks[1].action.reject.reason==="The certificate was not issued."')
            check('document.getElementById("actor-label").textContent.includes("1 item to judge again")')
            pic("reverted-and-rejected")
            click("Undo")
            pic("recognised-write")
            dest.write_bytes(original.read_bytes() + b"\nOutside observation.\n")
            click("Save", "!busy && view.saved===5")
            if width == 390: click_selector('.phone-tabs [data-tab="inspector"]')
            click("Write to draft.md", selector="#inspector button")
            check(
                'document.querySelector(".save-receipt").innerText.includes("Nothing was written") || detail.innerText.includes("Nothing was written")'
            )
            assert (
                dest.read_bytes() == original.read_bytes() + b"\nOutside observation.\n"
            )
            pic("write-refused")
            click(
                "Review outside version",
                'detail.textContent.includes("Outside observation.")',
                "#inspector button",
            )
            click("Use outside version", selector="#inspector button")
            check(
                'view.documents[0].blocks.at(-1).text.includes("Outside observation.") && view.remarks.filter(r=>r.restorable).length === 2'
            )
            check(
                '!Array.from(detail.querySelectorAll("button")).some(b=>b.textContent.startsWith("Revert text"))'
            )
            click("Restore earlier text changes (2)", selector="summary")
            click("Restore as one new edit")
            check(
                'view.documents[0].blocks.some(b=>b.text.includes("Confirmed for Monday")) && view.documents[0].blocks.at(-1).text.includes("Outside observation.")'
            )
            click("Undo")
            click("Undo")
            queue()
            click_selector("#queue details summary")
            click("Write to draft.md", selector="#queue button")
            check('document.querySelector("#queue .save-receipt").innerText.includes("Nothing was written")')
            assert (
                dest.read_bytes() == original.read_bytes() + b"\nOutside observation.\n"
            )
            pic("undone-import-refused")
            if width == 390:
                click_selector('.phone-tabs [data-tab="timeline"]')
                pic("history")
                queue()
                pic("remarks-tab")
            call("/url", {"url": "about:blank"})
        shutil.rmtree(next((root / ".critx/work").glob("draft-*/sessions")))
        (root / "add-remarks").touch()
        with studio(root) as url:
            call("/url", {"url": url})
            check('document.getElementById("inspector-title").textContent==="draft.md changed outside the studio"')
            assert boxes()==measurements[0][1]
            pic("outside-on-open")
            click("Review outside version", 'detail.innerText.includes("Outside observation.")', "#inspector button")
            click("Keep reviewing session text", selector="#inspector button")
            check('detail.innerText.includes("draft.md stays as it is") && ![...detail.querySelectorAll("button")].some(b=>b.textContent==="Keep reviewing session text")')
            pic("kept-session-version")
            check('!view.documents[0].blocks.at(-1).text.includes("Outside observation.")')
            check('document.querySelectorAll(".note").length===27')
            check("view.unjudged===0")
            note(2)
            applied = js("return view.remarks[1].decision")
            documents = js("return view.documents")
            queue()
            click("Select several")
            for extra in ["extra-0", "extra-1"]:
                click_selector(f'.queue-row:has([data-note="{extra}"]) input')
            click("Review selection (2)")
            click("Accept 2 remarks")
            assert js("return view.remarks[1].decision") == applied
            assert js("return view.documents") == documents
            check('["extra-0","extra-1"].every(id=>view.remarks.find(r=>r.id===id).action==="accept")')
            click("Save", "!busy && !view.dirty")
            check("view.saved===6 && view.save_result.changed_subjects.length===0")
            check('view.events.at(-1).label.includes("Resumed from saved revision 5")')
            open_ids = js(
                'return view.remarks.filter(r=>r.severity==="blocking" && !r.closed).map(r=>r.id)'
            )
            all_blockers = js(
                'return view.remarks.filter(r=>r.severity==="blocking").map(r=>r.id)'
            )
            pic("resumed")
            # Keeping the session text does not offer a write which will only fail.
            if width == 390:
                click_selector('.phone-tabs [data-tab="inspector"]')
            check('![...detail.querySelectorAll("button")].some(b=>b.textContent==="Write to draft.md")')
            click("Review outside version", 'detail.innerText.includes("Outside observation.")', "#inspector button")
            assert (
                dest.read_bytes() == original.read_bytes() + b"\nOutside observation.\n"
            )
            pic("kept-review-outside")
            call("/url", {"url":"about:blank"})
            call("/goog/cdp/execute", {"cmd":"Network.clearBrowserCookies","params":{}})
            call("/url", {"url":url})
            check('document.querySelector("[role=alert]")?.textContent.includes("fresh address")')
            pic("fresh-address")
            call("/url", {"url": "about:blank"})
        suite = root / "suite"
        repo = suite / "demo"
        (repo / "crates/demo").mkdir(parents=True)
        for i in range(12):
            (repo / f"crates/demo/item{i}.rs").write_text(f"// {i}\nfn test() {{}}\n")
        (repo / "README.md").write_text("# Test package\n")
        (repo / "icon.png").write_bytes(b"\x89PNG\xff")
        def git(*args):
            subprocess.run(["git", *args], cwd=repo, check=True, timeout=10,
                           env=dict(os.environ, GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1"))
        git("init", "-q", "--template=", "-b", "main")
        git("add", ".")
        git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "base")
        code = repo / "crates/demo/item2.rs"
        code.write_text('// <b>literal</b>\nlet x = "é";\n')
        with studio(suite, ["--suite", "--package", "demo", "--base", "demo=HEAD", "--studio"]) as url:
            call("/url", {"url": url})
            check('view?.documents.length === 14 && document.querySelector("#blocks h1")')
            pic("package")
            click("Changed")
            check("matching.length === 1")
            text('.package-nav input', "item2")
            click_selector('[data-path="crates/demo/item2.rs"]', 'ui.doc.endsWith("item2.rs") && !busy')
            check('draft.querySelectorAll(".source-line").length === 2 && !draft.querySelector("b") && draft.querySelector(".source-diff")')
            pic("source")
            selected = js("""
                const line = draft.querySelector('[data-line="2"]');
                const selection = getSelection();
                selection.setBaseAndExtent(line, 0, line, line.childNodes.length);
                const span = selectedCode();
                selection.removeAllRanges();
                return span;
            """)
            assert selected == f"s{code.read_bytes().index(b'let')}-{code.stat().st_size}", selected
            click_selector('[data-line="2"]')
            check('targetText().includes("é")')
            click("Comment")
            text("#inspector textarea", "Check the encoding")
            click("Add comment")
            check('detail.textContent.includes("Check the encoding")')
            for task in ["explain", "summarise", "questions"]:
                ask(task)
                check('detail.textContent.includes("Check the original site card")')
            ask("propose", "Replace this line")
            check('view.remarks.some(r=>r.proposal && r.document===ui.doc)')
            queue()
            text('.package-nav input', "")
            click("All")
            click("Whole document")
            key("]")
            check('ui.doc.endsWith("item3.rs")')
            key("[")
            check('ui.doc.endsWith("item2.rs")')
            text('.package-nav input', "icon")
            click_selector('[data-path="icon.png"]', 'ui.doc==="icon.png" && !busy')
            check('draft.textContent.includes("SHA-256") && !detail.textContent.includes("Ask agent")')
            click_selector(".asset-info")
            check('ui.target==="document" && draft.querySelector(".asset-info").closest("[data-target]").dataset.target==="document"')
            if width == 390:
                click_selector('.phone-tabs [data-tab="inspector"]')
            click("Comment")
            text("#inspector textarea", "Check the image dimensions")
            click("Add comment")
            check('ui.target==="document" && detail.textContent.includes("Check the image dimensions")')
            if width != 390:
                text('.package-nav input', "item1")
                click_selector('[data-path="crates/demo/item1.rs"]', 'ui.doc.endsWith("item1.rs") && !busy')
                click_selector('button.event', 'ui.doc==="icon.png" && !busy')
                check('ui.target==="document" && detail.textContent.includes("Check the image dimensions")')
            pic("binary")
            call("/url", {"url":"about:blank"})
        with studio(repo, ["--package", "--studio"]) as url:
            call("/url", {"url":url})
            check('view?.required === 14 && view.unjudged === 14')
            check('view.documents.every(d=>d.status==="added")')
            click("Unjudged")
            check("matching.length === 14")
            text('.package-nav input', "icon")
            click_selector('[data-path="icon.png"]', 'ui.doc==="icon.png" && !busy')
            click_selector('#queue > details > summary')
            click("Reviewed: no findings")
            check('view.unjudged === 13 && doc().unjudged_count === 0 && !matching.length')
            text('.package-nav input', "item3")
            click_selector('[data-path="crates/demo/item3.rs"]', 'ui.doc.endsWith("item3.rs") && !busy')
            click("Waive item…")
            text("#inspector textarea", "Generated from the checked source")
            click("Record waiver")
            check("view.waivers.length === 1 && view.unjudged === 13")
            click("Whole document")
            if width == 390:
                click_selector('.phone-tabs [data-tab="inspector"]')
            click("Edit text")
            check('detail.querySelector("textarea").value.includes("fn test()")')
            text("#inspector textarea", "fn replacement() {}")
            click("Replace text")
            check('draft.textContent.includes("fn replacement() {}")')
            queue()
            text('.package-nav input', "item4")
            click_selector('[data-path="crates/demo/item4.rs"]', 'ui.doc.endsWith("item4.rs") && !busy')
            click("Reviewed: no findings")
            check('doc().unjudged_count === 0')
            click("Save", "!busy && !view.dirty")
            check('view.saved===1 && view.receipt.changed_subjects.includes("crates/demo/item3.rs")')
            assert (repo / "crates/demo/item3.rs").read_text() == "// 3\nfn test() {}\n"
            call("/url", {"url":"about:blank"})
        (repo / "z.rs").write_text("fn added() {}\n")
        git("add", "z.rs")
        with studio(repo, ["--package", "--studio"]) as url:
            call("/url", {"url": url})
            check('view?.documents.length === 15')
            click_selector('[data-path="z.rs"]', 'ui.doc==="z.rs" && !busy')
            click("Undo")
            check('view.documents.length===14 && ui.doc===view.active_document && doc().blocks')
            click("Redo")
            check('view.documents.length===15')
            queue()
            click_selector('[data-path="z.rs"]', 'ui.doc==="z.rs" && !busy')
            if width == 390:
                click_selector('.phone-tabs [data-tab="inspector"]')
            click("Edit text")
            text("#inspector textarea", "fn changed() {}")
            click("Replace text")
            click("Save", "!busy && !view.dirty")
            check('view.saved===2 && view.receipt.changed_subjects.includes("z.rs")')
            call("/url", {"url":"about:blank"})
        git("rm", "-q", "icon.png", "crates/demo/item3.rs")
        git("mv", "crates/demo/item2.rs", "renamed.rs")
        with studio(repo, ["--package", "--studio"]) as url:
            call("/url", {"url": url})
            check('view?.documents.filter(d=>d.status==="deleted").length===3')
            click("Save", "!busy && !view.dirty")
            check('view.saved===3 && view.waivers.length===0')
            published = repo / ".critx/work/package-demo/review/review-r3.json"
            waiver, = json.loads(published.read_bytes())["waivers"]
            assert waiver["reason"] == "Generated from the checked source"
            call("/url", {"url":"about:blank"})
        (repo / "crates/demo/item4.rs").write_text("// 4\nfn next() {}\n")
        saved = subprocess.run(
            [binary, "review", "--package"], cwd=repo, check=True, timeout=30,
            env=dict(os.environ, XDG_CONFIG_HOME=str(output / "config"), XDG_STATE_HOME=str(output / "state")),
            stdout=subprocess.PIPE,
        )
        result = json.loads(saved.stdout)["result"]
        assert result["revision"] == 4 and result["judgements"]["imported"] == 2, result
        record = json.loads((repo / result["review"]["key"]).read_bytes())
        assert {s["path"] for s in record["baselines"]} == {
            "icon.png", "crates/demo/item2.rs", "crates/demo/item3.rs",
        }
        assert record["comments"] and record["proposals"] and record["edits"] and record["waivers"]
        if os.environ.get("REVIEW_STUDIO_CERT"):
            work = next((root / ".critx/work").glob("draft-*"))
            helper = os.environ["REVIEW_STUDIO_TEST_BINARY"]
            subprocess.run([helper,"--exact","analyze_saved_fixture","--nocapture"], check=True,
                           env=dict(os.environ, REVIEW_STUDIO_ANALYZE=str(work.parent),
                                    REVIEW_STUDIO_ANALYZE_WORK=work.name, REVIEW_STUDIO_ANALYZE_ID="review"))
            cert = json.loads((work.parent / "analyze-r6/result.json").read_bytes())
            assert set(open_ids) == {r["target"] for r in cert["obligations"] if r["target"] in all_blockers and r["outcome"] != "pass"}
    finally:
        (output / f"boxes-{width}.json").write_text(json.dumps(measurements, indent=2))
        try:
            if sid:
                wire("DELETE", "/session/" + sid)
        finally:
            driver.terminate()
            driver.wait(timeout=10)
            shutil.rmtree(root / "chrome", ignore_errors=True)


for width, height in [(1440, 900), (390, 844)]:
    session(width, height)
