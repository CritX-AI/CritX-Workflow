const $ = (id) => document.getElementById(id);
const state = {
  run: new URLSearchParams(location.search).get("run"),
  page: null,
  selected: null,
  filter: "",
  ticket: 0,
  detail: 0,
  // Set when a refresh failed; every render keeps the stale mark until a request succeeds.
  stale: null,
};
const elem = (tag, text) => {
  const n = document.createElement(tag);
  if (text != null) n.textContent = text;
  return n;
};
async function get(url) {
  const r = await fetch(url);
  if (!r.ok) {
    throw Error(
      r.status === 410
        ? "Snapshot expired; refresh the listing."
        : "Observation unavailable.",
    );
  }
  return r.json();
}
function fields(data) {
  const dl = elem("dl");
  for (const [label, value] of Object.entries(data)) {
    if (value == null || value === "") continue;
    dl.append(
      elem("dt", label),
      elem(
        "dd",
        Array.isArray(value) ? value.join(", ") || "None" : String(value),
      ),
    );
  }
  return dl;
}
function list(title, items, empty) {
  const box = elem("div");
  box.className = "summary-part";
  box.append(elem("h3", title));
  if (!items.length) {
    box.append(elem("p", empty));
    return box;
  }
  const ul = elem("ul");
  for (const item of items) {
    const li = elem("li");
    if (typeof item === "string") li.textContent = item;
    else li.append(...item);
    ul.append(li);
  }
  box.append(ul);
  return box;
}
const who = { owner: "Owner", operator: "Operator", round: "Round" };
// One release round as its capture shows it. In order: the round's state, what happens next and
// who does it, what is held and why, then what is done as counts with the names behind a control.
function releaseSummary(p) {
  const v = p.release, box = $("release");
  if (!v) {
    box.hidden = true;
    box.replaceChildren();
    return;
  }
  const parts = [elem("p", v.status)];
  parts[0].className = "round-state";
  if (v.state === "missing") {
    box.replaceChildren(...parts);
    box.hidden = false;
    return;
  }
  const earlier = [];
  for (const line of v.lineage ?? []) {
    if (line.startsWith("Earlier round ")) earlier.push(elem("p", line));
    else parts.push(elem("p", line));
  }
  if (earlier.length) {
    const history = elem("details");
    history.append(elem("summary", "Earlier delivery"), ...earlier);
    parts.push(history);
  }
  const grid = elem("div");
  grid.className = "summary";
  const held = [...v.summary.held];
  if (v.checks) {
    const notRun = v.checks.targets.filter((t) => t.not_run || t.failed);
    for (const t of notRun) {
      held.push(
        `Checks on ${t.target}: ${t.not_run} of ${t.total} not run${
          t.failed ? `, ${t.failed} failed` : ""
        } (checks as of ${v.checks.captured_at}).`,
      );
    }
  }
  const done = list("Done", v.summary.done, "Nothing is done yet.");
  if (v.summary.done_steps.length) {
    const d = elem("details");
    d.append(elem("summary", "Steps that are done"), elem("p", v.summary.done_steps.join(", ")));
    done.append(d);
  }
  if (v.checks) {
    const d = elem("details");
    d.append(elem("summary", "Checks"), elem("p", v.checks.as_of));
    for (const w of v.checks.words) d.append(elem("p", w));
    done.append(d);
  }
  grid.append(
    list(
      "Next, and who does it",
      v.summary.next.map((n) => {
        const b = elem("b", who[n.who] + ": ");
        return [b, document.createTextNode(n.words)];
      }),
      v.state === "open"
        ? "Nothing is waiting for a person."
        : "Nothing: the round is closed.",
    ),
    list("Held, and why", held, "Nothing is held."),
    done,
  );
  parts.push(grid);
  const about = elem(
    "p",
    v.sequence === p.sequence && (!v.captured_at || v.captured_at === p.captured_at)
      ? v.preparation
      : `Steps as of ${v.captured_at || p.captured_at}, journal sequence ${v.sequence}. ${v.preparation}`,
  );
  about.className = "about";
  if (about.textContent !== "Prepared.") parts.push(about);
  if (v.correction) {
    parts.push(elem("p", v.correction.words));
    for (const r of v.correction.replaced || []) parts.push(elem("p", r.words));
  }
  const late = Object.entries(v.may_still_arrive);
  if (late.length) {
    parts.push(
      list(
        "Writes that may still arrive",
        late.map(([s, w]) => `${s}: ${w}`),
        "",
      ),
    );
  }
  box.replaceChildren(...parts);
  box.hidden = false;
}
function delivered(row) {
  return row.step?.delivered;
}
function rowsOf(p) {
  if (!p.release) return p.rows;
  const steps = p.release.steps.map((s) => ({
    kind: "step",
    id: s.id,
    state: s.label,
    step: s,
  }));
  return steps.filter(r => !delivered(r)).concat(p.rows, steps.filter(delivered));
}
function statusLine(p) {
  const at = p.captured_at ? ` taken at ${p.captured_at}` : "";
  const seq = p.sequence != null ? `, journal sequence ${p.sequence}` : "";
  const head = state.stale
    ? `Stale: the dashboard cannot be reached (${state.stale}). It still shows the capture${at}${seq}.`
    : p.status === "stale"
    ? `Stale: showing the capture${at}${seq}. ${p.reason}`
    : p.status === "unknown"
    ? `Unknown: ${p.reason}. Nothing about this ${
      state.run ? "round" : "workspace"
    } is known.`
    : `Current capture${at}${seq}.`;
  const parts = [head];
  if (p.notice) parts.push(p.notice);
  if (p.status === "unknown") return parts.join(" ");
  if (state.run && p.release) {
    parts.push(
      p.release.checks
        ? `${p.release.checks.total} checks attached, as a separate capture.`
        : "Check results are not attached.",
    );
  } else if (state.run) {
    parts.push(
      `${p.total} required. ` +
        Object.entries(p.counts).map(([s, n]) => `${n} ${s}`).join(", ") + ".",
    );
  } else {
    parts.push(
      p.round_listing === "unknown"
        ? "Active rounds unknown: no round observer is attached, so this shows records and frozen plans, not live state."
        : p.round_listing === "observed"
        ? "Active rounds listed."
        : p.round_listing + ".",
    );
  }
  return parts.join(" ");
}
function render() {
  const p = state.page;
  if (!p) return;
  const rows = rowsOf(p).filter((r) =>
    [r.id, r.kind, r.target, r.suite, r.state].join(" ").toLowerCase().includes(
      state.filter.toLowerCase(),
    )
  );
  if (!rows.some((r) => identity(r) === state.selected)) {
    state.selected = rows[0] ? identity(rows[0]) : null;
  }
  const release = p.release;
  const audiences = [...new Set(release?.steps.flatMap(s => s.destination ? [s.destination.audience] : []) || [])];
  $("title").textContent = release?.product
    ? `${release.product} ${release.version}, ${[...audiences, release.environment].join(", ")}: ${release.round}`
    : state.run || "Workspace";
  $("back").hidden = !state.run;
  $("list-title").textContent = state.run
    ? p.release ? "Steps and checks" : "Required cells"
    : "Current records and rounds";
  $("status").textContent = statusLine(p);
  releaseSummary(p);
  const nodes = [];
  let deliveredHeading = false;
  for (const row of rows) {
    const b = elem("button");
    if (delivered(row) && !deliveredHeading) {
      nodes.push(elem("h3", "Already delivered (not part of your answer)"));
      deliveredHeading = true;
    }
    const groups = row.step ? release.batches.filter(b => b.steps.includes(row.id)).map(b => b.name) : [];
    b.append(elem("span", row.id), elem("small", [...groups, row.state || row.kind].join(": ")));
    b.setAttribute("aria-current", String(identity(row) === state.selected));
    if (row.step) b.dataset.state = row.step.state;
    b.onclick = () => {
      state.selected = identity(row);
      for (const n of $("rows").children) {
        n.setAttribute("aria-current", String(n === b));
      }
      detail(row);
    };
    nodes.push(b);
  }
  if (!nodes.length) {
    nodes.push(
      elem(
        "p",
        state.filter
          ? "No matching items."
          : p.status === "unknown"
          ? "Not known: nothing is listed because nothing could be read."
          : "No items listed.",
      ),
    );
  }
  $("rows").replaceChildren(...nodes);
  detail(rows.find((r) => identity(r) === state.selected));
}
function identity(r) {
  return r.kind + ":" + (r.key || r.id);
}
function stepDetail(s, content) {
  if (s.delivered) content.append(elem("p", "Already delivered (not part of your answer)."));
  if (!s.delivery || !s.delivered) content.append(elem("p", s.words));
  if (s.delivery) {
    for (const line of s.delivery.trimEnd().split("\n")) content.append(elem("p", line.trim()));
  } else if (s.destination) {
    content.append(elem("p", state.page.release.delivery_unavailable || "Sealed file details are not attached to this capture."));
  }
  if (s.reason) content.append(elem("p", s.reason));
  if (s.message_kept) {
    content.append(
      elem("p", "The provider's message is kept in private evidence; it is not shown here."),
    );
  }
  for (const h of s.handed_over || []) content.append(elem("p", h.words));
  if (s.held) {
    const box = elem("div");
    box.className = "held";
    // The first sentence repeats the step's own words.
    for (const w of s.held.words.slice(1)) box.append(elem("p", w));
    content.append(box);
  }
  const d = s.destination;
  const a = s.answer;
  const id = (i) =>
    i && (i.shown || (i.recorded ? "An identifier is recorded, not shown here." : null));
  const hosted = state.page?.release?.hosted.find((h) => h.step === s.id);
  content.append(fields({
    State: s.label,
    Kind: s.kind,
    Needs: s.needs,
    "Waiting for": s.waiting_for.map((b) =>
      `${b.step} (${b.state.replaceAll("_", " ")})`
    ),
    Destination: d && `${d.service} ${d.coordinate} (${d.audience})`,
    Attempts: `${s.attempts} of 3 used`,
    Job: hosted &&
      (id(hosted.job) || "No job identifier is recorded."),
    "Owner's answer": a &&
      `${a.allow ? "Allow" : "Deny"} recorded on sheet ${a.sheet}${
        a.expires ? ", with expiry " + a.expires : ""
      }`,
    Claim: s.claim &&
      `Attempt ${s.claim.attempt}, fence ${s.claim.fence}, claimed at ${s.claim.claimed_at}, lease until ${s.claim.lease_until}`,
    "No attempt before": s.wait_until,
    "Destination digest": s.held?.last_read?.digest,
    "Reading evidence": s.held?.last_read?.evidence,
    Receipt: s.receipt?.state,
    Identifier: hosted ? null : id(s.receipt?.identifier),
    Evidence: s.receipt?.evidence,
    "May still arrive": s.may_still_arrive,
    "Kept from revision": s.carried_from,
  }));
}
function frozenDetail(f, content) {
  content.append(elem("p", f.words));
  const table = elem("table"), head = elem("tr");
  const targets = Object.keys(f.targets);
  head.append(elem("th", "Suite"), ...targets.map((t) => elem("th", t)));
  const thead = elem("thead");
  thead.append(head);
  const body = elem("tbody");
  const suites = [...new Set(f.cells.map((c) => c.suite))];
  for (const suite of suites) {
    const tr = elem("tr");
    tr.append(elem("th", suite));
    for (const t of targets) {
      const n = f.cells.filter((c) => c.suite === suite && c.target === t)
        .length;
      tr.append(elem("td", n ? `${n} frozen` : ""));
    }
    body.append(tr);
  }
  table.append(thead, body);
  const wrap = elem("div");
  wrap.className = "matrix";
  wrap.append(table);
  content.append(wrap);
}
async function detail(r) {
  const ticket = ++state.detail, box = $("detail");
  const content = document.createDocumentFragment();
  function publish() {
    if (ticket !== state.detail) return;
    const id = r ? identity(r) : "";
    $("selected").textContent = r?.id || "Observation";
    box.replaceChildren(content);
    if (box.dataset.shown !== id) box.scrollTop = 0;
    box.dataset.shown = id;
  }
  const p = state.page;
  let historyDetails;
  if (!r) {
    content.append(
      elem(
        "p",
        state.filter
          ? "Change the filter to see other items."
          : "Refresh when the workspace changes.",
      ),
    );
    if (p.head) content.append(fields({ "Model head": p.head }));
    publish();
    return;
  }
  try {
    if (r.kind === "step") {
      stepDetail(r.step, content);
    } else if (r.kind === "record") {
      const v = await get(`/api/records/${p.snapshot}/${r.key}`);
      if (ticket !== state.detail) return;
      content.append(
        fields({
          Format: v.format,
          Revision: v.revision,
          Bytes: v.bytes,
          "SHA-256": v.sha256,
        }),
      );
      if (v.frozen) frozenDetail(v.frozen, content);
    } else if (r.kind === "round") {
      const b = elem("button", r.release ? "View release round" : "View required cells");
      b.onclick = () => navigate(r.id);
      if (r.release) content.append(elem("p", r.release));
      content.append(
        fields({
          "Required cells": r.release && !r.required ? null : r.required,
          "Journal sequence": r.sequence,
          Plan: r.plan,
        }),
        b,
      );
    } else {
      const a = r.latest;
      content.append(fields({
        Suite: r.suite,
        Target: r.target,
        Features: r.features,
        State: r.state,
        Reason: r.reason,
        Attempt: a?.id,
        Result: a?.stages.map((s) => s.result).filter(Boolean).join(", ") ||
          "Not observed",
        Collection: r.collection.replaceAll("_", " "),
        Cleanup: r.cleanup.replaceAll("_", " "),
      }));
      if (a) {
        const d = elem("details"),
          summary = elem("summary", "Attempt history and evidence");
        d.append(summary);
        historyDetails = d;
        d.ontoggle = async () => {
          if (!d.open || d.children.length > 1) return;
          try {
            let url = `/api/history/${r.history_snapshot}/${
              encodeURIComponent(r.id)
            }`;
            const items = document.createDocumentFragment();
            do {
              const h = await get(url);
              if (ticket !== state.detail) return;
              for (const a of h.rows) {
                items.append(
                  fields({
                    Attempt: a.id,
                    State: a.state,
                    "Cancellation requested": a.cancellation_requested,
                  }),
                );
                for (const s of a.stages) {
                  items.append(fields({
                    Stage: s.activity,
                    Check: s.check,
                    State: s.state,
                    Fence: s.fence,
                    Lease: s.lease_until,
                    Reconciliation: s.reconciliation,
                    "Stop observed": s.stop_observed,
                    Result: s.result,
                    Evidence: s.evidence,
                    Reason: s.reason,
                  }));
                }
              }
              url = h.next
                ? `/api/history/${r.history_snapshot}/${
                  encodeURIComponent(r.id)
                }?cursor=${encodeURIComponent(h.next)}`
                : null;
            } while (url);
            d.append(items);
          } catch (e) {
            d.append(elem("p", e.message));
          }
        };
      }
    }
    if (state.run && p.plan) {
      const d = elem("details");
      d.append(elem("summary", "Plan binding"), elem("code", p.plan));
      content.append(d);
    }
    if (p.head) {
      const d = elem("details");
      d.append(elem("summary", "Model head"), elem("code", p.head));
      content.append(d);
    }
    if (historyDetails) content.append(historyDetails);
  } catch (e) {
    if (ticket === state.detail) content.append(elem("p", e.message));
  }
  publish();
}
async function refresh() {
  const ticket = ++state.ticket;
  try {
    const url = state.run
      ? "/api/runs/" + encodeURIComponent(state.run)
      : "/api/current";
    let p = await get(url);
    if (ticket !== state.ticket) return;
    // Paint the first page, with the round's summary, before the remaining pages arrive.
    state.stale = null;
    state.page = p;
    render();
    let next = p.next;
    while (next) {
      const part = await get(url + "?cursor=" + encodeURIComponent(next));
      if (ticket !== state.ticket) return;
      if (part.notice && part.snapshot !== p.snapshot) {
        // The capture of the earlier pages is gone: start again from the fresh one.
        p = part;
        state.page = p;
        render();
        next = p.next;
        continue;
      }
      if (
        part.snapshot !== p.snapshot || part.total !== p.total ||
        p.rows.length + part.rows.length > p.total || !part.rows.length
      ) throw Error("Listing expired; refresh the observation.");
      p.rows.push(...part.rows);
      if (part.status === "stale") {
        p.status = part.status;
        p.reason = part.reason;
      }
      next = part.next;
    }
    render();
  } catch (e) {
    if (ticket === state.ticket) {
      if (state.page) {
        state.stale = e.message.replace(/\.$/, "");
        render();
      } else $("status").textContent = "Unknown: " + e.message;
    }
  }
}
function navigate(run) {
  state.run = run;
  state.stale = null;
  state.selected = null;
  state.filter = $("filter").value = "";
  state.page = null;
  ++state.detail;
  const url = new URL(location);
  if (run) url.searchParams.set("run", run);
  else url.searchParams.delete("run");
  history.replaceState(null, "", url);
  refresh();
}
$("back").onclick = () => navigate(null);
$("refresh").onclick = () => refresh();
$("filter").oninput = (e) => {
  state.filter = e.target.value;
  render();
};
refresh();
