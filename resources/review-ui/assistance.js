/* Authored CritX review assistance. No storage, automatic connections, or review mutations. */
(() => {
  "use strict";
  function mount({ root, packet, getDisclosure = () => ({}) }) {
    if (!root || !packet) throw new Error("Assistance requires a review packet and container");
    const el = (tag, text, attrs = {}) => {
      const n = document.createElement(tag);
      if (text !== null) n.textContent = text;
      for (const [key, value] of Object.entries(attrs)) n.setAttribute(key, String(value));
      return n;
    };
    const button = (text) => el("button", text, { type: "button" });
    const field = (label, control) => { const n = el("label", label); n.append(control); return n; };
    const status = el("p", "Optional interpretation is separate from evidence, local notes, owner decisions and authority.", { role: "status" });
    const connect = button("Connect to configured assistance");
    const agent = el("select", null, { "aria-label": "Configured ACP agent" });
    const task = el("select", null, { "aria-label": "Assistance task" });
    const question = el("textarea", null, { rows: 3, maxlength: 8192 });
    const documents = el("fieldset", null); documents.append(el("legend", "Exact documents to disclose"));
    const units = el("fieldset", null); units.append(el("legend", "Review items to identify"));
    const entry = el("select", null, { "aria-label": "Disclosure entry document" });
    const prepare = button("Preview exact disclosure");
    const preview = el("pre", "Select current documents, then preview the exact request before sending.", { tabindex: 0 });
    const confirm = el("input", null, { type: "checkbox" });
    const send = button("Send confirmed disclosure");
    const cancel = button("Request cancellation");
    const exportButton = button("Export separate suggestions");
    const output = el("pre", "", { tabindex: 0, "aria-label": "Streamed suggestions" });
    const activity = el("p", "", { role: "status" });
    const attribution = el("pre", "", { tabindex: 0, "aria-label": "Terminal attribution" });
    root.classList.add("review-assistance");
    root.append(el("h2", "Optional ACP interpretation"), status, connect,
      field("Agent", agent), field("Task", task), field("Question (optional)", question), units, documents,
      field("Entry document", entry), prepare, preview,
      field("I confirm this exact agent, task, question and raw document disclosure.", confirm),
      send, cancel, exportButton, activity, output, attribution);
    let token = null, agents = [], snapshot = null, active = false, result = null, liveId = null;
    const docChecks = new Map(), unitChecks = new Map();
    const docById = new Map(packet.documents.map((d) => [d.id, d]));
    function invalidate() { snapshot = null; confirm.checked = false; send.disabled = true; }
    function syncEntry() {
      const selected = entry.value;
      entry.replaceChildren(...[...docChecks].filter(([, c]) => c.checked).map(([id]) => el("option", docById.get(id).path, { value: id })));
      if ([...entry.options].some((o) => o.value === selected)) entry.value = selected;
      invalidate();
    }
    for (const doc of packet.documents) {
      const check = el("input", null, { type: "checkbox" }); docChecks.set(doc.id, check);
      documents.append(field(`${doc.label || doc.path} · ${doc.bytes} bytes · ${doc.sha256}`, check));
      check.addEventListener("change", syncEntry);
    }
    for (const unit of packet.units || []) {
      const check = el("input", null, { type: "checkbox" }); unitChecks.set(unit.id, check);
      units.append(field(unit.label || unit.id, check));
      check.addEventListener("change", () => {
        if (check.checked) for (const id of [...(unit.source_ids || unit.sources || []), ...(unit.evidence_ids || unit.evidence || [])]) {
          if (docChecks.has(id)) docChecks.get(id).checked = true;
        }
        syncEntry();
      });
    }
    units.hidden = unitChecks.size === 0;
    const meta = document.querySelector('meta[name="critx-review-assist"]');
    const base = meta && meta.content === "/__critx/review/v1" && /^https?:$/.test(location.protocol) ? meta.content : null;
    const controls = [agent, task, question, documents, units, entry, prepare, confirm];
    function state() {
      controls.forEach((c) => { c.disabled = active || !token; });
      connect.disabled = active || Boolean(token) || !base;
      send.disabled = active || Boolean(liveId) || !token || !snapshot || !confirm.checked;
      cancel.disabled = !liveId;
      exportButton.disabled = !result;
    }
    function fail(error) { status.textContent = error instanceof Error ? error.message : "Assistance request failed. Review data is unchanged."; }
    async function request(path, options = {}) {
      const response = await fetch(base + path, { ...options, credentials: "same-origin", redirect: "error", cache: "no-store",
        headers: { ...(token ? { "X-CritX-Review-Token": token } : {}), ...(options.body ? { "Content-Type": "application/json" } : {}) } });
      if (!response.ok) {
        const error = new Error(`Assistance host rejected the request (${response.status}). No retry was sent.`);
        error.status = response.status; throw error;
      }
      return response;
    }
    function syncTasks() {
      task.replaceChildren(el("option", "Choose a task…", { value: "" }), ...(agents.find((a) => a.id === agent.value)?.tasks || []).filter((t) => ["summarize", "questions", "explain"].includes(t)).map((t) => el("option", ({ summarize: "Summarize selected context", questions: "Generate review questions", explain: "Explain selected context" })[t], { value: t })));
      invalidate();
    }
    connect.addEventListener("click", async () => {
      connect.disabled = true; status.textContent = "Connecting to the explicitly configured local host…";
      try {
        const bootstrap = await (await request("/bootstrap")).json();
        if (bootstrap.packet_sha256 !== packet.packet_sha256 || typeof bootstrap.token !== "string") throw new Error("Host packet does not match this review. No disclosure sent.");
        token = bootstrap.token;
        const inventory = await (await request("/agents")).json();
        agents = inventory.agents.filter((a) => a.transport === "acp" && a.permissions === "deny");
        agent.replaceChildren(el("option", "Choose a configured agent…", { value: "" }), ...agents.map((a) => el("option", `${a.label} · ${a.profile || "no profile"} · client permissions denied`, { value: a.id })));
        syncTasks(); status.textContent = agents.length ? "Connected. Choose an agent and task, then explicitly select documents to disclose. Client permissions are denied; the agent's own tools are not sandboxed." : "No ACP agents with denied client permissions are configured. Review remains available offline.";
      } catch (error) { token = null; fail(error); }
      state();
    });
    agent.addEventListener("change", syncTasks);
    [task, question, entry].forEach((c) => c.addEventListener("input", invalidate));
    prepare.addEventListener("click", () => {
      try {
        const selectedDocs = [...docChecks].filter(([, c]) => c.checked).map(([id]) => docById.get(id));
        const selected_ids = [...unitChecks].filter(([, c]) => c.checked).map(([id]) => id).concat(selectedDocs.map((d) => d.id));
        if (!selectedDocs.length || selectedDocs.length > 32 || selected_ids.length > 32) throw new Error("Select 1–32 documents and at most 32 combined document/item IDs.");
        const context = getDisclosure() || {};
        const chosenEntry = docById.get(entry.value)?.path;
        if (!chosenEntry || !agent.value || !task.value) throw new Error("Choose an agent, task and selected entry document.");
        snapshot = { request_id: crypto.randomUUID(), agent: agent.value, task: task.value,
          ...(question.value ? { question: question.value } : {}), packet_sha256: packet.packet_sha256,
          selected_ids, entry: selectedDocs.some((d) => d.path === context.entry) ? context.entry : chosenEntry,
          artifacts: selectedDocs.map((d) => ({ path: d.path, content: d.text })) };
        if (new TextEncoder().encode(JSON.stringify(snapshot)).length > 1024 * 1024) throw new Error("Exact disclosure exceeds 1 MiB. Select fewer or smaller documents.");
        preview.textContent = JSON.stringify(snapshot, null, 2); confirm.checked = false;
        status.textContent = "Inspect the entire exact request below. Sending starts the selected configured agent only after confirmation.";
      } catch (error) { invalidate(); fail(error); }
      state();
    });
    confirm.addEventListener("change", state);
    send.addEventListener("click", async () => {
      if (!snapshot || !confirm.checked || active) return;
      const disclosure = snapshot; active = true; liveId = disclosure.request_id;
      result = { format: "critx-review-suggestions/1", suggestion_only: true, packet_sha256: packet.packet_sha256, disclosure, events: [], terminal_observed: false };
      output.textContent = ""; attribution.textContent = ""; activity.textContent = "Waiting for configured ACP agent…"; state();
      let reader;
      try {
        const response = await request("/query", { method: "POST", body: JSON.stringify(disclosure) });
        if (!response.headers.get("content-type")?.includes("application/x-ndjson") || !response.body) throw new Error("Host did not return an NDJSON stream.");
        reader = response.body.getReader(); const decoder = new TextDecoder();
        let pending = "", sequence = 0, total = 0;
        const event = (line) => {
          if (!line.trim()) return;
          const value = JSON.parse(line);
          if (result.terminal_observed || value.request_id !== disclosure.request_id || value.sequence !== sequence++ || !["text", "tool", "complete", "cancelled", "error"].includes(value.kind)) throw new Error("Assistance stream identity or ordering is invalid.");
          result.events.push(value);
          if (value.kind === "text") {
            if (typeof value.data?.text !== "string") throw new Error("Assistance text event is invalid.");
            output.append(document.createTextNode(value.data.text));
          } else if (value.kind === "tool") activity.textContent = value.data?.status === "denied"
            ? "Client capability request denied. No permission was granted."
            : `Agent-reported tool status: ${value.data?.status || "reported"}. This is not independent execution evidence.`;
          else {
            result.terminal_observed = true; attribution.textContent = JSON.stringify(value, null, 2);
            activity.textContent = `Observed terminal event: ${value.kind}. Suggestions remain separate from review records and native results.`;
          }
        };
        while (true) {
          const chunk = await reader.read();
          if (chunk.done) { pending += decoder.decode(); if (pending.trim()) event(pending); break; }
          total += chunk.value.byteLength;
          if (total > 8 * 1024 * 1024) throw new Error("Assistance stream exceeds the browser's 8 MiB display bound.");
          pending += decoder.decode(chunk.value, { stream: true });
          let end; while ((end = pending.indexOf("\n")) !== -1) { event(pending.slice(0, end)); pending = pending.slice(end + 1); }
        }
        if (!result.terminal_observed) throw new Error("Stream ended without an observed terminal event. Agent termination is unconfirmed.");
        status.textContent = "Assistance stream finished. Export suggestions separately if needed.";
      } catch (error) {
        result.transport_error = error instanceof Error ? error.message : "Stream failed"; fail(error);
        if ([400, 403, 409, 429].includes(error?.status)) { result.rejected_http_status = error.status; liveId = null; }
        if (reader) await reader.cancel().catch(() => {});
      } finally { active = false; if (result.terminal_observed) liveId = null; invalidate(); state(); }
    });
    cancel.addEventListener("click", async () => {
      if (!liveId) return;
      const requestId = liveId, cancelledResult = result;
      cancel.disabled = true;
      try {
        const receipt = await (await request("/cancel", { method: "POST", body: JSON.stringify({ request_id: requestId }) })).json();
        (cancelledResult.cancellation_receipts ||= []).push(receipt);
        if (receipt.terminal_observed && !active && liveId === requestId) liveId = null;
        if (result === cancelledResult) activity.textContent = `Cancellation requested: ${Boolean(receipt.cancellation_requested)}. Continue observing the stream; acknowledgment alone does not prove termination.`;
      } catch (error) { if (result === cancelledResult) fail(error); }
      state();
    });
    exportButton.addEventListener("click", () => {
      if (!result) return;
      const url = URL.createObjectURL(new Blob([JSON.stringify(result, null, 2)], { type: "application/json" }));
      const a = el("a", "", { href: url, download: `critx-suggestions-${result.disclosure.request_id}.json` }); a.click();
      setTimeout(() => URL.revokeObjectURL(url), 1000);
    });
    if (!base) status.textContent = "Offline: optional ACP assistance is unavailable. No connection is attempted. Explicitly serve this file with the configured review-serve companion to enable it.";
    state();
    return { dispose() { root.replaceChildren(); } };
  }
  globalThis.CritxReviewAssistance = Object.freeze({ mount });
})();
