// SPDX-License-Identifier: Apache-2.0
// Reading projections only. All record fields go through text nodes. The
// native renderer alone supplies diagram markup. Source owns every anchor.
"use strict";
function renderPreview(file) {
  const p = file.preview;
  const pane = el("section", null, "reading-view");
  pane.setAttribute("aria-label", "Subject preview");
  draft.append(pane);
  if (p.error) {
    pane.append(el("p", p.error, "agent-error"));
  } else if (p.kind === "svg") {
    const img = el("img");
    img.alt = file.path;
    img.onerror = () => pane.replaceChildren(el("p", "SVG unavailable. Check the XML in Source."));
    img.src = "data:image/svg+xml;charset=utf-8," + encodeURIComponent(file.blocks.map(b => b.text).join(""));
    pane.append(img);
  } else if (p.kind === "diagram") {
    loadDiagramAssets().then(() => {
      if (!pane.isConnected) return;
      pane.innerHTML = p.html;
      const book = pane.querySelector("[data-rgd]");
      if (book) window.RegenDiagram.mount(book);
      else if (!pane.querySelector(".rgd-static")) throw Error("Diagram unavailable. Inspect the book in Source.");
    }).catch(e => pane.replaceChildren(el("p", e.message, "agent-error")));
  } else if (p.kind === "table") {
    const [head, ...rows] = p.rows;
    readingTable(pane, "Data", head, rows, p.count);
  } else {
    readRecord(pane, p.data);
  }
}

function excerpt(value) {
  if (value === undefined) return "Unreported";
  if (typeof value === "number" && Number.isInteger(value) && !Number.isSafeInteger(value)) return "See Source for exact digits";
  const text = typeof value === "string" ? value : JSON.stringify(value);
  return text.length > 360 ? text.slice(0, 360) + "…" : text;
}
function readingTable(pane, title, labels, rows, total = rows.length) {
  const wrap = el("div", null, "reading-table");
  const table = el("table");
  const count = total > rows.length ? "First " + rows.length + " of " + total : total;
  pane.append(el("h3", title + " (" + count + ")"), wrap);
  wrap.tabIndex = 0;
  wrap.setAttribute("role", "region");
  wrap.setAttribute("aria-label", title);
  wrap.append(table);
  function add(parent, tag, fields) {
    const tr = el("tr");
    for (const field of fields) {
      const cell = el(tag);
      if (tag === "th") cell.scope = "col";
      cell.append(field instanceof Node ? field : excerpt(field));
      tr.append(cell);
    }
    parent.append(tr);
  }
  add(table.createTHead(), "th", labels);
  const body = table.createTBody();
  for (const row of rows) add(body, "td", row);
}

const readingSections = new Map([
  ["critx.verification-recipe/1", "steps inventory"],
  ["critx.target-measurement/1", "channels samples provenance"],
  ["critx.instrumentation-equivalence/1", "requirement_ids timing_budget isolation uninstrumented_trace instrumented_trace"],
  ["critx.examination/1", "obligations checks subjects readers"],
  ["critx-plan/1", "criteria cells routes scope orchestration"],
  ["critx.plan/1", "criteria cells routes scope orchestration"],
  ["critx.decision/1", "results owner_input observed_commits"],
  ["critx.repo-graph/2", "nodes edges targets unresolved"],
  ["critx.repo-graph-overlay/1", "subsystems annotations links inputs"],
  ["critx.repo-brief/1", "assurance invariants subsystems packages modules checks missing omitted"],
  ["regen.requirement-set/1", "requirements mapping sources"],
  ["regen.transformation-metrics/2", "metrics kinds members adapters timing"],
  ["regen.element-trace/2", "steps layers listing"],
  ["regen.roundtrip/2", "steps comparisons differences metrics legs"],
  ["critx.workload-spec/2", "services networks volumes"],
  ["critx.workload-review/2", "services checks findings projection diagnostics"],
  ["critx.rollout-review/1", "obligations outstanding slots membership strict_dependencies diagnostics"],
]);
const readingArray = value => Array.isArray(value) ? value : [];
const readingName = key => cap(key.replaceAll("_", " "));

function readRecord(pane, data) {
  if (Array.isArray(data)) return readRows(pane, "Entries", data);
  const format = typeof data.format === "string" ? data.format : "JSON";
  pane.append(el("h2", excerpt(format)), el("p", "Recorded values. Use Source for exact bytes and comments.", "meta"));
  if (format === "critx.assurance-set/1") return readSet(pane, data);
  if (format === "critx.add-bundle/2") return readBundle(pane, data);
  const fields = Object.keys(data).filter(k => k !== "format");
  const order = new Set((readingSections.get(format) || "").split(" "));
  const metadata = fields.filter(k => !order.has(k));
  if (metadata.length) readingTable(pane, "Fields", ["Field", "Value"],
    metadata.slice(0, 40).map(k => [readingName(k), data[k]]), metadata.length);
  if (format === "critx.repo-graph/2") {
    const counts = new Map(["package", "module", "test", "requirement", "gsn_goal", "gsn_solution"].map(key => [key, 0]));
    let symbols = 0;
    for (const node of readingArray(data.nodes)) {
      if (typeof node?.kind !== "string") continue;
      counts.set(node.kind, (counts.get(node.kind) || 0) + 1);
      symbols += readingArray(node.symbols).length;
    }
    readingTable(pane, "Graph counts", ["Kind", "Count"],
      [["Symbols", symbols], ["Edges", readingArray(data.edges).length], ...Array.from(counts).slice(0, 32)]);
  }
  if (format === "critx.repo-graph-overlay/1") readAnnotations(pane, data);
  if (format === "critx.repo-brief/1" && Array.isArray(data.assurance?.notes)) {
    readRows(pane, "Annotation bindings", data.assurance.notes);
  }
  // Prefer the fields that answer the review question, then any additional
  // collections in the supplied version. Keep rows and columns local to the pane.
  const sections = [...new Set([...order, ...fields])].filter(k =>
    Object.hasOwn(data, k) && data[k] && typeof data[k] === "object");
  for (const key of sections.slice(0, 12)) readRows(pane, readingName(key), data[key]);
  if (sections.length > 12) pane.append(el("p", "More sections in Source.", "meta"));
}

function readRows(pane, name, entries) {
  if (!Array.isArray(entries)) {
    const keys = Object.keys(entries);
    readingTable(pane, name, ["Field", "Value"], keys.slice(0, 100).map(k => [k, entries[k]]), keys.length);
    return;
  }
  const sample = entries.slice(0, 100);
  if (!sample.length || sample.some(r => !r || Array.isArray(r) || typeof r !== "object")) {
    readingTable(pane, name, ["Value"], sample.map(row => [row]), entries.length);
    return;
  }
  const fields = new Set(sample.flatMap(r => Object.keys(r).slice(0, 64)));
  const priority = "id key criterion title label statement name question check target required outcome verdict status disposition state reason kind unit value".split(" ");
  const columns = [...new Set([...priority.filter(k => fields.has(k)), ...fields])].slice(0, 10);
  if (!columns.length) return;
  readingTable(pane, name, columns.map(readingName),
    sample.map(row => columns.map(k => Object.hasOwn(row, k) ? row[k] : undefined)), entries.length);
}

function readAnnotations(pane, data) {
  const annotations = readingArray(data.annotations);
  const nodes = new Map();
  for (const doc of view.documents) {
    const graph = doc.preview?.data;
    if (graph?.format !== "critx.repo-graph/2" || graph.workspace_id !== data.workspace_id) continue;
    for (const node of readingArray(graph.nodes)) {
      if (typeof node?.id === "string" && typeof node.source?.key === "string")
        nodes.set(node.id, nodes.has(node.id) ? null : node.source.key);
    }
  }
  const rows = annotations.slice(0, 100).map(note => {
    const id = note?.target_id;
    const key = nodes.has(id) ? nodes.get(id) : typeof id === "string" ?
      id.replace(/^(?:mod|module|file|contract|asset):/, "") : null;
    const doc = view.documents.find(d => d.path === key && d.status !== "deleted");
    const sha = note?.bound_sha256;
    const status = !sha ? "Unbound" : !doc ? "Unavailable" : sha === doc.sha256 ? "Fresh" : "Stale";
    return [note?.target_id, status, sha, doc?.sha256, note?.summary, note?.invariants];
  });
  readingTable(pane, "Annotation bindings", ["Target", "Binding", "Bound SHA-256", "Reviewed SHA-256", "Summary", "Invariants"], rows, annotations.length);
}

function readBundle(pane, data) {
  const gates = readingArray(data.gates);
  const rules = ["CLAIM-FIRST", "GRAPH-IMPACT", "TRANSFORM", "CHALLENGE", "SEPARATION", "BUNDLE-GATE"];
  readingTable(pane, "ADD gates", ["Rule", "Status", "Note", "Evidence"], rules.map(s => {
    const id = "CX-ADD-" + s;
    const matches = gates.filter(g => g?.rule_id === id);
    const gate = matches[0];
    return [id, matches.length > 1 ? "Duplicate" : gate?.status, gate?.note, gate?.evidence];
  }));
  const coverage = data.review_coverage;
  const rows = [["Lock SHA-256", data.guidelines_lock?.sha256], ["Required", coverage?.required_units ?? coverage?.required],
    ["Covered", coverage?.covered_units ?? coverage?.covered], ["Missing", coverage?.missing_subjects ?? coverage?.missing], ["Discovery", data.test_discovery ?? data.discovery],
    ["Examination", data.examination], ["Domain acceptance", data.authority_boundary?.domain_acceptance],
    ["Release authorized", data.authority_boundary?.release_authorized]];
  readingTable(pane, "Review coverage and authority", ["Field", "Value"], rows);
  if (data.trace_summary) readRows(pane, "Requirement trace", data.trace_summary);
  if (data.reviews) readRows(pane, "Reviews", data.reviews);
}

function readSet(pane, data) {
  const members = readingArray(data.cases);
  const links = readingArray(data.links);
  pane.append(el("p", "Root case · " + excerpt(data.root)));
  const destination = (member, goal) => {
    if (!member?.root_goal) return member?.key;
    return button(member.key, async () => {
      if (await switchFile(member.key) && view.argument && !view.argument.error) {
        toggleArgument(true);
        chooseArgument(goal || member.root_goal);
      }
    });
  };
  readingTable(pane, "Member cases", ["Case", "Path", "Root goal", "Binding", "Authority boundary"],
    members.slice(0, 100).map(m => {
      const file = view.documents.find(d => d.path === m?.key && d.status !== "deleted");
      return [m?.id, destination(m), m?.root_goal, m?.root_goal ? "SHA-256 matches" :
        file ? "Check size and SHA-256" : "Outside this review", m?.authority_boundary];
    }), members.length);
  readingTable(pane, "Cross-case bindings", ["From", "Element", "Kind", "Module", "Goal", "Path"],
    links.slice(0, 100).map(l => [l?.case, l?.id, l?.kind, l?.module, l?.goal,
      destination(members.find(m => m?.id === l?.module), l?.goal)]), links.length);
}
