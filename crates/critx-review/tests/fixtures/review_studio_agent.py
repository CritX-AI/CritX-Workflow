# SPDX-License-Identifier: Apache-2.0
"""A stdio ACP agent for Review Studio tests; no provider or network."""

import json
import os
from pathlib import Path
import sys
import time

if Path(sys.argv[0]).name == "agy":
    log = Path(__file__).with_suffix(".log")
    if sys.argv[1:] == ["acp", "--include-default-customizations=false"]:
        sys.argv[1:] = [os.environ["STUDIO_AGY_FIXTURE"], "one ; $HOME", "*", str(log)]
    else:
        with log.open("a", encoding="utf-8") as output:
            output.write("print\n")
        assert "--sandbox" in sys.argv and "--disable-slash-commands" in sys.argv
        assert "--include-default-customizations=false" not in sys.argv
        assert sys.argv[-2] == "-p" and not sys.stdin.read()
        instruction, payload = sys.argv[-1].split("\n", 1)
        assert "Do not use tools or edit files." in instruction
        assert json.loads(payload)["text"] == "Original **draft**.\n"
        print("Printed once")
        sys.exit(0)

mode, literal, wildcard, *extra = sys.argv[1:]
assert literal == "one ; $HOME" and wildcard == "*"
if mode == "pi-luna":
    assert extra == [
        "--print", "--no-session", "--no-tools", "--no-extensions",
        "--model", "gpt-6-luna", "--thinking", "minimal",
        "--offline", "--no-mcp", "--no-context-files", "--no-skills",
        "--no-prompt-templates", "--no-approve", "--agent-dir", str(Path.cwd() / "agent"),
    ]
    assert os.environ["CRITX_MEMORY_MODE"] == "none" and os.environ["CRITX_HOOKS"] == "off"
    assert "NECRO_PI_CONTEXT_MODE" not in os.environ and "PI_SESSION_ID" not in os.environ
    instruction, context = sys.stdin.read().split("\n", 1)
    assert "Do not use tools or edit files." in instruction
    assert json.loads(context)["text"] == "Original **draft**.\n"
    print(" \nRefined text — done.")
    sys.exit(0)

# Antigravity modes may name a transcript file: one line per request method received.
transcript = Path(extra[0]) if mode.startswith("agy-") and extra else None


def record(frame):
    if transcript is not None:
        with transcript.open("a", encoding="utf-8") as log:
            log.write(frame.get("method", "response") + "\n")


def send(**frame):
    print(json.dumps({"jsonrpc": "2.0", **frame}), flush=True)


def read():
    frame = json.loads(sys.stdin.readline())
    assert frame["jsonrpc"] == "2.0"
    record(frame)
    return frame


def receive(method):
    frame = read()
    assert frame["method"] == method
    return frame["id"], frame["params"]


def chunk(text, session="fixture", kind="agent_message_chunk"):
    send(method="session/update", params={
        "sessionId": session,
        "update": {"sessionUpdate": kind, "content": {"type": "text", "text": text}},
    })


def option(key, category, current, *values):
    return {
        "id": key, "category": category, "type": "select", "currentValue": current,
        "options": [{"value": value, "name": name} for value, name in values],
    }


def set_option(key, value):
    request, params = receive("session/set_config_option")
    assert params == {"sessionId": "fixture", "configId": key, "value": value}
    return request


def expect_disconnect():
    line = sys.stdin.readline()
    if line:
        record(json.loads(line))
        raise AssertionError("unexpected ACP request")
    sys.exit(0)


initialize, params = receive("initialize")
assert params["protocolVersion"] == 1 and params["clientCapabilities"] == {}
if mode == "agy-no-init":
    sys.exit(0)
if mode == "oversized":
    sys.stdout.buffer.write(b"x" * ((8 << 20) + 1))
    sys.stdout.buffer.flush()
    time.sleep(60)
    sys.exit(0)
if mode == "version":
    send(id=initialize, result={"protocolVersion": 2})
    sys.exit(0)
if mode == "bad_id":
    send(id=initialize + 1, result={"protocolVersion": 1})
    sys.exit(0)
info = {} if mode == "fallback" else {"agentInfo": {"name": "fixture-agent", "version": "1"}}
if mode.startswith("agy-"):
    info = {"agentInfo": {"name": "Antigravity ACP Server", "version": "1"}}
send(id=initialize, result={"protocolVersion": 1, "agentCapabilities": {}, **info})

session, params = receive("session/new")
assert os.path.isabs(params["cwd"])
if mode == "generic-mcp":
    [server] = params["mcpServers"]
    assert server["name"] == "regen" and os.path.isabs(server["command"])
    assert server["args"] == ["mcp", "--root", "fixture"]
    assert isinstance(server["env"], list)
else:
    assert params["mcpServers"] == []
if mode.startswith("omp-"):
    assert extra[:6] == [
        "--no-tools", "--no-extensions", "--no-skills", "--no-context-files",
        "--no-session", "--system-prompt",
    ]
    assert extra[7] == "--config" and extra[9:] == ["acp"]
    config = json.loads(Path(extra[8]).read_bytes())
    assert config["retry"]["modelFallback"] is False
    assert config["contextPromotion"]["enabled"] is False
    assert config["memory"]["backend"] == "off"
    assert config["advisor"]["enabled"] is False
    assert config["mcp"]["enableProjectConfig"] is False
if mode.startswith(("omp-", "claude-", "agy-", "generic-")):
    assert Path.cwd().samefile(params["cwd"])
    claude = mode.startswith("claude-")
    agy = mode.startswith("agy-")
    generic = mode.startswith("generic-")
    discovery = mode.endswith("-discover")
    listed = mode.startswith("generic-list") or mode in (
        "generic-discover",
        "agy-legacy-models",
        "agy-legacy-models-discover",
    )
    if claude:
        sdk = params["_meta"]["claudeCode"]["options"]
        if discovery:
            assert "model" not in sdk and "effort" not in sdk
        else:
            assert sdk["model"] == "claude-opus-5-5" and sdk["effort"] == "medium"
        assert sdk["tools"] == sdk["plugins"] == sdk["settingSources"] == []
        assert sdk["strictMcpConfig"] and sdk["settings"]["disableAllHooks"]
        assert not sdk["persistSession"] and not sdk["allowDangerouslySkipPermissions"]
        assert not sdk["settings"]["autoMemoryEnabled"]
        model_id, shown_model, model_name = "claude-opus-5-5", "opus", "Opus 5.5"
        effort_id, chosen_effort = "effort", "medium"
    elif agy:
        assert "_meta" not in params
        if mode == "agy-carbon":
            model_id, shown_model, model_name = "gemini-4-carbon-high", "gemini-4-carbon-high", "Gemini 4 Carbon"
            effort_id, chosen_effort = "thought_level", "high"
        else:
            model_id, shown_model, model_name = "gemini-4-neon", "gemini-4-neon", "Gemini 4 Neon"
            effort_id, chosen_effort = "thought_level", "xhigh"
    else:
        if generic:
            assert "_meta" not in params
        model_id = "openai-codex/gpt-6.3-astra" if mode == "omp-astra" else "openai-codex/gpt-6-sol"
        shown_model, model_name = model_id, model_id
        effort_id, chosen_effort = "thinking", "xhigh" if mode == "omp-astra" else "high"
        if generic:
            model_id = shown_model = model_name = "fixture/custom"
            effort_id, chosen_effort = "depth", "medium"
    modes = option("mode", "mode", "auto" if claude else "default",
                   ("auto", "Auto"), ("default", "Default"), ("accept-edits", "Accept Edits"), ("plan", "Plan"))
    if mode == "claude-drift":
        model_name = "Opus 6"
    model_option_id = "engine" if generic else "model"
    # agy-current reports the requested model as current before any selection.
    initial_model = shown_model if mode == "agy-current" else "wrong"
    models = option(model_option_id, "model", initial_model, ("wrong", "Wrong"), (shown_model, model_name))
    if generic:
        models["options"] = [{"group": "fixture", "name": "Fixture models", "options": models["options"]}]
    efforts = option(effort_id, "thought_level", "low", ("low", "Low"), (chosen_effort, "Requested"))
    config = {"configOptions": [modes, efforts] if listed else [modes, models, efforts]}
    if agy and not listed:
        ids = ["gemini-4-neon", "gemini-4-carbon-high", "gemini-4-hydrogen",
               "gemini-pro-orchestrator-neon", "gemini-pro-orchestrator",
               "gemini-pro-orchestrator-argon", "claude-opus-5-5", "claude-sonnet-5-5"]
        models = option("model", "model", shown_model if mode == "agy-current" else ids[2],
                        *((key, key.replace("-", " ").title()) for key in ids))
        efforts = option("thought_level", "thought_level", "low",
                         *((key, key.title()) for key in ["low", "medium", "high", "xhigh"]))
        modes = option("mode", "mode", "default", ("default", "Default"),
                       ("accept-edits", "Accept Edits"), ("auto", "Auto"), ("plan", "Plan"))
        config = {"configOptions": [models, efforts, modes]}
    model_list = {"currentModelId": "wrong", "availableModels": [
        {"modelId": "wrong", "name": "Wrong"},
        {"modelId": shown_model, "name": model_name},
    ]}
    advertised = {"models": model_list} if listed else {}
    send(id=session, result={"sessionId": "fixture", **config, **advertised})
    if discovery:
        expect_disconnect()
    if claude or agy:
        chosen_mode = set_option("mode", "plan")
        if mode != "agy-mode-drift":
            modes["currentValue"] = "plan"
        send(id=chosen_mode, result=config)
        if mode in ("agy-mode-drift", "agy-legacy-models"):
            expect_disconnect()
    if listed:
        model, params = receive("session/set_model")
        assert params == {"sessionId": "fixture", "modelId": model_id}
        if mode == "generic-list-rejected":
            send(id=model, error={"code": -32602, "message": "Model refused\nby fixture " + "x" * 300})
            expect_disconnect()
        model_list["currentModelId"] = model_id
        send(id=model, result={})
    elif mode != "claude-drift":
        model = set_option(model_option_id, model_id)
        if mode == "omp-rejected":
            send(id=model, error={"code": -32602, "message": "Model refused\nby fixture " + "x" * 300})
        else:
            if mode not in ("omp-wrong", "agy-model-drift"):
                models["currentValue"] = shown_model
            send(id=model, result=config)
    if mode in ("omp-rejected", "omp-wrong", "claude-drift", "agy-model-drift"):
        # An unconfirmed model must never receive the review text.
        expect_disconnect()
    effort = set_option(effort_id, chosen_effort)
    if mode not in ("omp-effort", "claude-effort", "agy-effort"):
        efforts["currentValue"] = chosen_effort
    send(id=effort, result=config)
    if mode in ("omp-effort", "claude-effort", "agy-effort"):
        expect_disconnect()
    assert efforts["currentValue"] == chosen_effort
    if listed:
        assert model_list["currentModelId"] == model_id
    else:
        assert models["currentValue"] == shown_model
else:
    chunk("Not part of the prompt turn.")
    if mode == "hang":
        Path(extra[0]).write_text(str(os.getpid()), encoding="ascii")
    send(id=session, result={"sessionId": "fixture"})
if mode == "hang":
    # The large prompt cannot be written unless the client can interrupt a blocked stdin write.
    time.sleep(60)
    sys.exit(0)

prompt, params = receive("session/prompt")
if mode == "agy-disconnect":
    sys.exit(0)
assert params["sessionId"] == "fixture"
assert all(block["type"] == "text" for block in params["prompt"])
assert params["prompt"][0]["text"]
context = json.loads(params["prompt"][1]["text"])
if mode == "generic-argument":
    import hashlib
    assert params["prompt"][0]["text"].startswith("Propose GSN edits")
    assert json.loads(context["text"])["format"] == "critx.assurance-case/2"
    base = "sha256:" + hashlib.sha256(context["text"].encode()).hexdigest()
    assert context["remarks"] == {"base": base}
    request = context["request"]
    if request == "Wait":
        time.sleep(95)
    if request == "Slow":
        time.sleep(1)
    if request == "Malformed":
        chunk('{"changes":[')
    elif request == "Oversize":
        chunk("x" * 65537)
    elif request == "Refuse":
        send(id=prompt, result={"stopReason": "refusal"})
        sys.exit(0)
    elif request.startswith("Batch "):
        chunk(json.dumps({"base": base, "changes": json.loads(request[6:])}))
    else:
        add = {"op": "add", "kind": "goal", "claim_kind": "design_goal", "parent": "G1",
               "id": "Gacp", "link": "Lacp", "statement": "Check both alarm limits."}
        change = {"Remove": {"op": "remove", "id": "Gacp"},
                  "Forge": {**add, "evidence": {"path": "untrusted"}},
                  "Unknown": {"op": "write_file"}}.get(request, add)
        chunk(json.dumps({"base": "old" if request == "Stale" else base, "changes": [change]}))
    send(id=prompt, result={"stopReason": "end_turn"})
    sys.exit(0)
if mode == "generic-review" and context["request"] == "Echo remarks":
    chunk(json.dumps(context["remarks"]))
    send(id=prompt, result={"stopReason": "end_turn"})
    sys.exit(0)
if mode in ("generic-field", "agy-field"):
    assert context["text"] and isinstance(context["remarks"],list)
elif mode in ("generic-review", "generic-mcp"):
    assert context["text"] == "Pending"
    if context["request"] == "Clarify the state.":
        # The HTTP session accepted readiness before asking about the passage.
        assert context["remarks"] == []
    else:
        assert any(remark["id"] == "readiness" for remark in context["remarks"])
else:
    assert context == {
        "text": "Original **draft**.\n",
        "remarks": [{"id": "r1", "text": "Please clarify."}],
        "request": "Refine the first sentence.",
    }
chunk("Not replacement text.", kind="agent_thought_chunk")
chunk("Not this session.", session="other")
if mode.startswith("agy-"):
    for update in [
        {"sessionUpdate": "available_commands_update", "availableCommands": []},
        {"sessionUpdate": "config_option_update", **config},
        {"sessionUpdate": "current_mode_update", "currentModeId": "plan"},
        {"sessionUpdate": "agent_message_chunk", "content": {"type": "resource_link", "uri": "file:///ignored"}},
        {"sessionUpdate": "usage_update", "used": 123, "size": 1024},
    ]:
        send(method="session/update", params={"sessionId": "fixture", "update": update})
    chunk("Reasoning only", kind="agent_reasoning_chunk")
if mode in ("omp-switch", "agy-switch"):
    models["currentValue"] = "wrong"
    send(method="session/update", params={
        "sessionId": "fixture",
        "update": {"sessionUpdate": "config_option_update", **config},
    })
    sys.exit(0)
if mode == "agy-mode-switch":
    send(method="session/update", params={
        "sessionId": "fixture",
        "update": {"sessionUpdate": "current_mode_update", "currentModeId": "auto"},
    })
    sys.exit(0)
if mode == "generic-list-switch":
    model_list["currentModelId"] = "wrong"
    send(method="session/update", params={
        "sessionId": "fixture",
        "update": {"sessionUpdate": "config_option_update", **config, **advertised},
    })
    sys.exit(0)
if mode == "generic-mcp":
    name = "mcp__regen__regen_rules" if context["request"] != "Write" else "mcp__regen__regen_edit"
    send(method="session/update", params={"sessionId":"fixture","update":{
        "sessionUpdate":"tool_call","toolCallId":"look","title":name,"kind":"read"}})
    send(method="session/update", params={"sessionId":"fixture","update":{
        "sessionUpdate":"tool_call_update","toolCallId":"look","status":"completed"}})
if mode == "generic-tool":
    send(method="session/update", params={
        "sessionId": "fixture",
        "update": {"sessionUpdate": "tool_call", "toolCallId": "surprise"},
    })
    sys.exit(0)
for tool in ("fs/write_text_file", "terminal/create"):
    send(id=tool, method=tool, params={})
    response = read()
    assert response["id"] == tool and response["error"]["code"] == -32601

send(id="agent:tool", method="session/request_permission", params={
    "sessionId": "fixture", "toolCall": {"toolCallId": "1"},
    "options": [{"kind": "allow_once", "optionId": "a", "name": "Allow"},
                {"kind": "reject_once", "optionId": "r", "name": "Reject"}],
})
assert read() == {"jsonrpc": "2.0", "id": "agent:tool", "result": {
    "outcome": {"outcome": "selected", "optionId": "r"},
}}
send(id=7, method="session/request_permission", params={
    "sessionId": "fixture", "toolCall": {"toolCallId": "2"},
    "options": [{"kind": "allow_always", "optionId": "a", "name": "Always allow"},
                {"kind": "reject_always", "optionId": "r", "name": "Always reject"}],
})
assert read() == {"jsonrpc": "2.0", "id": 7, "result": {"outcome": {"outcome": "cancelled"}}}

if mode in ("generic-field", "agy-field"):
    if context["request"] == "Finish shortly":
        time.sleep(2)
    if context["request"] == "Wait":
        time.sleep(95)
    if context["request"] == "Two lines":
        chunk("Confirm with the steward.\nWrite the date on the site card.")
    elif params["prompt"][0]["text"].startswith("Refine"):
        chunk({"Pending":"Confirmed for Monday", "Verified":"Checked on site"}.get(context["text"],"Replacement handbook"))
    else:
        chunk("Check the original site card before changing the register.")
elif mode in ("generic-review","generic-mcp"):
    if params["prompt"][0]["text"].startswith("Explain the selected change"):
        chunk("The check precedes the update.\n"+chr(96)*3+"json\n")
        chunk(json.dumps({"format":"regen.diagram/1","id":"check","title":"Status",
            "root":"root","description":"Pending status","views":[{
            "id":"root","title":"Check status","description":"Check the current status.","size":"fit",
            "layout":{"kind":"architecture","direction":"down"},"nodes":[
                {"id":"a","label":"Input","description":"Pending"},
                {"id":"b","label":"Check","description":"Check status"}],
            "edges":[{"id":"e","from":"a","to":"b","label":"checks"}]}]}))
        chunk("\n"+chr(96)*3)
    else:
        chunk("Scheduled")
elif mode != "empty":
    chunk(" \nRefined ")
    chunk("text — done.\n")
send(id=prompt, result={"stopReason": "max_tokens" if mode == "partial" else "end_turn"})
