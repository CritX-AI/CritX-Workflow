// SPDX-License-Identifier: Apache-2.0
// Presentation only. ReGen owns drawing and navigation; the host checks every change.
const canvas = el("section", null, "argument-canvas"),
  properties = el("section", null, "argument-properties"),
  drawing = el("div", null, "argument-drawing"),
  caseBar = el("div", null, "argument-bar"),
  argumentButton = button("Argument", () => toggleArgument(true)),
  caseTitle = el("h2"), caseSummary = el("div"),
  caseNotice = el("p", null, "argument-notice");
let caseSelected, mountedCase, casePreview;
caseNotice.setAttribute("role", "alert");
caseTitle.id = "argument-heading";
canvas.setAttribute("aria-labelledby", caseTitle.id);
properties.setAttribute("aria-label", "Argument inspector");
caseBar.append(caseTitle, button("Source & review", () => toggleArgument(false)));
canvas.append(caseBar, caseSummary, drawing);
function argumentKey(e, key, mod, field) {
  if (e.target.closest(".argument-drawing") || waiting) return;
  const form = properties.querySelector("form");
  if (form && mod && key === "enter") {
    e.preventDefault();
    form.requestSubmit();
  } else if (form && key === "escape") {
    e.preventDefault();
    form.querySelector("[data-cancel]").click();
  } else if (!field && !mod && key === "g") {
    properties.querySelector("button[data-ask]")?.click();
  }
}
function toggleArgument(show) {
  ui.shaping = show;
  main.classList.toggle("shaping", show);
  if (!show) {
    showTab("inspector");
    document.querySelector(".skip-link").href = "#draft-heading";
    paper.firstChild.focus();
  } else {
    drawArgument();
    (properties.querySelector(".preview-heading,select,textarea,input,button") || caseTitle).focus();
  }
}
function mountArgument(a) {
  if (mountedCase === a.sha256) return;
  mountedCase = a.sha256;
  const previous = drawing.querySelector("[data-rgd]");
  if (previous) window.RegenDiagram?.unmount(previous);
  if (!a.diagram) {
    drawing.replaceChildren(el("p", `Diagram unavailable: ${a.diagram_error}. Use the element and relation list to inspect the full case.`));
    return;
  }
  drawing.replaceChildren(el("p", "Drawing the argument…"));
  loadDiagramAssets().then(() => {
    if (mountedCase !== a.sha256) return;
    drawing.innerHTML = a.diagram; // Only the native ReGen fragment, never a proposal or source field.
    const book = drawing.querySelector("[data-rgd]");
    const prior = document.activeElement;
    const picked = caseSelected;
    if (book) window.RegenDiagram.mount(book);
    drawing.querySelector('[data-case-control="Diagram"][aria-pressed="false"]')?.click();
    if (picked && picked !== caseSelected && !ui.argumentDraft && !casePreview) inspectArgument(picked);
    prior?.focus({preventScroll:true});
  }).catch(() => {
    drawing.replaceChildren(el("p", "Diagram controls unavailable. Reload or choose an element in the inspector."));
  });
}
function drawArgument() {
  const a = view.argument;
  if (!argumentButton.isConnected) paper.firstChild.prepend(argumentButton);
  if (!canvas.isConnected) main.append(canvas, properties);
  if (ui.shaping === undefined && outside) ui.shaping = false;
  if (outside && !outside.kept && writeRegion === detail && ui.justSaved) ui.shaping = false;
  ui.shaping ??= !a.reading;
  main.classList.toggle("shaping", ui.shaping);
  document.querySelector(".skip-link").href = ui.shaping ? "#argument-heading" : "#draft-heading";
  caseTitle.tabIndex = -1;
  if (casePreview && (casePreview.revision !== view.revision || a.error)) {
    casePreview = null;
    ui.argumentDraft = false;
  }
  if (a.error) {
    ui.argumentDraft = false;
    const book = drawing.querySelector("[data-rgd]");
    if (book) window.RegenDiagram?.unmount(book);
    delete properties.dataset.selection;
    caseTitle.textContent = "Case check failed";
    caseSummary.className = "";
    caseSummary.textContent = a.error;
    mountedCase = null;
    drawing.replaceChildren();
    properties.replaceChildren(el("p", "Check the source and evidence files. Use Source & review for annotations."),
      button("Recheck case", load));
    return;
  }
  caseTitle.textContent = `${a.case.title} · revision ${a.case.revision.number}`;
  if (!ui.shaping) return;
  const index = el("details", null, "case-index case-related");
  const bound = a.nodes.filter(n => n.evidence || n.cites?.length);
  index.append(el("summary", `Evidence and citations (${bound.length})`));
  if (!bound.length) index.append(el("p", "No solution evidence or context citations in this case."));
  for (const n of bound)
    index.append(caseLink(n.id, `${n.id}: ${n.evidence?.path || n.statement}`));
  caseSummary.className = "case-overview";
  caseSummary.replaceChildren(impactLine(a.impact, a.case.root_goal, true), index);
  if (a.binding_gaps) caseSummary.prepend(chip(a.binding_gaps + " bindings missing or stale in this review", "advisory"));
  mountArgument(a);
  if (!casePreview && (!ui.argumentDraft || !properties.querySelector("form"))) inspectArgument(caseSelected);
  else if (properties.querySelector("form")?.dataset.revision !== String(view.revision) && !casePreview)
    caseNotice.textContent = "The review changed. Cancel and reopen this form on the current revision.";
}
drawing.addEventListener("regen:diagram-select", e => {
  const id = e.detail.node || e.detail.edge;
  if (id && id !== caseSelected && !casePreview && !properties.querySelector("form") && !waiting) inspectArgument(id);
});
const words = s => cap(s.replaceAll("_", " "));
const relationName = l => `${l.id}: ${l.from} ${words(l.kind).toLowerCase()} ${l.to}`;
function caseLink(id, label) {
  const b = button(label, () => {
    if (casePreview || properties.querySelector("form")) {
      status("Finish the current edit or dismiss the preview before changing the selection.");
      return;
    }
    chooseArgument(id);
  });
  b.dataset.caseId = id;
  return b;
}
const supportState = supported => supported ? "structurally supported" : "support open";
function hasBindingGap(goal) {
  const a = view.argument;
  return a?.binding_gaps > 0 && a.unbound_goals?.includes(goal) !== false;
}
function impactLine(impact, root, navigate = false) {
  const line = el("details", null, "case-impact");
  const gaps = impact.goals.length + impact.strategies.length;
  const open = impact.challenges.reduce((count, c) => count + (c.status === "open"), 0);
  const supported = goal => impact.support[goal] === true && !hasBindingGap(goal);
  line.append(el("summary", `${root}: ${supportState(supported(root))} · ${gaps} undeveloped · ${open} open ${open === 1 ? "challenge" : "challenges"}`));
  line.ontoggle = () => {
    if (!line.open || line.childElementCount > 1) return;
    const list = el("div", null, "case-related");
    const row = (id, label) => {
      const n = navigate ? caseLink(id, label) : el("p", label);
      if (navigate && id === caseSelected) n.setAttribute("aria-current", "location");
      list.append(n);
    };
    for (const c of impact.challenges) row(c.id, `${words(c.status)}: ${c.from} challenges ${c.to} (${c.id})`);
    for (const [name, ids] of [["Undeveloped", impact.goals], ["Undeveloped", impact.strategies],
      ["Defeated", impact.defeated_nodes], ["Defeated", impact.defeated_links], ["Lost support through defeat", impact.lost_support]])
      for (const id of ids) row(id, `${name}: ${id}`);
    for (const goal of Object.keys(impact.support))
      row(goal, `${goal}: ${supportState(supported(goal))}`);
    line.append(el("p", impact.complete && supported(root) && !view.argument?.binding_gaps
      ? "Links and file bindings passed. Evaluate evidence sufficiency separately."
      : "Check open links and missing or stale file bindings before relying on support."), list);
  };
  return line;
}
function chooseArgument(id, keepFocus = false) {
  // Use the renderer's own fragment navigation, including child views.
  const key = CSS.escape(id);
  const target = drawing.querySelector(`[data-detail-node="${key}"],[data-detail-edge="${key}"]`);
  if (target) location.hash = target.id;
  inspectArgument(id);
  (keepFocus ? properties.querySelector("select") : properties.querySelector(".case-selection"))?.focus({preventScroll:true});
}
function inspectArgument(id) {
  const a = view.argument;
  const items = [...a.nodes, ...a.links];
  const byId = new Map(items.map(n => [n.id, n]));
  const item = byId.get(id) || byId.get(a.case.root_goal);
  caseSelected = item.id;
  ui.argumentDraft = false;
  caseNotice.textContent = "";
  const picker = select("Element or relation", items.map(n => [n.id, n.statement ? `${n.id} · ${words(n.kind)}: ${n.statement}` : relationName(n)]), item.id, v => chooseArgument(v, true));
  const heading = el("h2", `${item.id} · ${words(item.kind)}`, "case-selection");
  heading.tabIndex = -1;
  properties.dataset.selection = item.id;
  properties.replaceChildren(field("Element or relation", picker), heading);
  for (const b of caseSummary.querySelectorAll("[data-case-id]")) {
    if (b.dataset.caseId === item.id) b.setAttribute("aria-current", "location");
    else b.removeAttribute("aria-current");
  }
  if (item.statement) {
    properties.append(el("p", item.statement, "selected-text"));
    const states = [`Recorded: ${words(item.status)}`, item.undeveloped && "Undeveloped", item.uninstantiated && "Uninstantiated", item.defeated && "Defeated", item.claim_kind && words(item.claim_kind), item.module && `Module ${item.module}`];
    properties.append(el("p", states.filter(Boolean).join(" · "), "meta"));
    if (Object.hasOwn(a.impact.support, item.id)) {
      const gap = hasBindingGap(item.id);
      const supported = a.impact.support[item.id] === true && !gap;
      properties.append(el("p", `Check: ${supportState(supported)}. ` +
        (gap ? "Check the missing or stale files this goal depends on." :
          item.undeveloped ? "Identify the reasoning or evidence this goal needs." :
          supported ? "Check that the evidence addresses this claim." : "Trace the support links and outstanding challenges."),
        supported ? "meta" : "attention"));
    }
  } else {
    properties.append(el("p", relationName(item) + (item.defeated ? " · Defeated" : "")));
  }
  const disputes = a.impact.challenges.filter(c => [c.id, c.from, c.to].includes(item.id));
  if (disputes.length) {
    const issues = el("div", null, "case-related case-challenges");
    for (const c of disputes) {
      const label = `${words(c.status)}: ${c.from} challenges ${c.to}`;
      issues.append(c.id === item.id ? el("p", label) : caseLink(c.id, label));
    }
    properties.append(issues);
  }
  for (const binding of [item.evidence, ...(item.cites || [])].filter(Boolean)) {
    const box = el("section", null, "case-binding");
    box.append(el("h3", binding.class ? words(binding.class) : "Context citation"));
    const path = ui.doc.split("/").slice(0, -1);
    for (const piece of binding.path.split("/")) {
      if (piece === "..") path.pop();
      else if (piece !== ".") path.push(piece);
    }
    const match = view.documents.find(d => d.path === path.join("/") && d.status !== "deleted");
    if (match) {
      const current = match.sha256 === binding.sha256.replace(/^sha256:/, "");
      box.append(button(binding.path, async () => {
        if (await switchFile(match.path)) {
          showTab("queue");
          paper.firstChild.focus();
        }
      }, "binding"), current ? chip("SHA-256 matches", "accept") : chip("SHA-256 differs", "advisory"));
    } else {
      box.append(el("p", binding.path, "binding"));
      if (a.reading) box.append(chip("Outside this review", "question"));
    }
    box.append(el("p", binding.sha256, "binding"));
    if (binding.kind) box.append(el("p", `${words(binding.kind)} / ${words(binding.dimension)}`, "meta"));
    if (binding.property) box.append(el("p", `Property: ${binding.property}`));
    properties.append(box);
  }
  if (item.evidence || item.cites?.length)
    properties.append(el("p", `Paths are relative to ${ui.doc}. Compare the named files with these digests and read what they establish.`, "meta"));
  const tools = el("div", null, "tools");
  if (view.mutate && !a.reading) {
    const action = (label, mode, primary) => tools.append(button(label, () => argumentForm(item, mode), primary && "primary"));
    if (item.statement) action("Edit", "update", true);
    else action("Move relation", "move", true);
    if (view.settings?.defaults) {
      const ask = button("Ask agent", () => argumentForm(item, "ask"));
      ask.dataset.ask = "";
      ask.disabled = waiting;
      tools.append(ask);
    }
    action("Challenge", "challenge");
    action("Add element", "add");
    action("Connect", "connect");
    if (["context", "solution", "supported_by", "in_context_of"].includes(item.kind)) action("Claim point", "point");
    action("Modules", "module");
    if (item.id !== a.case.root_goal) action("Remove", "remove");
    if (view.settings && !view.settings.defaults) tools.append(el("p", unavailableAgent(view.settings), "meta"));
    if (!view.settings) tools.append(el("p", "ACP assistance is unavailable in this session. Use Edit or Add element to preview changes yourself.", "meta"));
  } else tools.append(el("p", a.reading
    ? "Use Source & review for remarks and judgments. Open this case as a single draft to edit its structure."
    : "Read only. Use Source & review for remarks. Editing and agent proposals require a host with case editing enabled.", "meta"));
  properties.append(tools, caseNotice);
  const related = el("div", null, "case-related");
  const go = (id, label) => related.append(caseLink(id, label));
  if (item.id !== a.case.root_goal) go(a.case.root_goal, `Root goal: ${a.case.root_goal}`);
  if (item.from) {
    go(item.from, `From: ${item.from}`);
    go(item.to, `To: ${item.to}`);
  }
  if (item.claim_point) go(item.claim_point.confidence, `${item.claim_point.id} confidence: ${item.claim_point.confidence}`);
  for (const n of items) {
    if (n.claim_point?.confidence === item.id) go(n.id, `Confidence for ${n.claim_point.id} on ${n.id}`);
    if (n.kind !== "challenges" && (n.from === item.id || n.to === item.id)) {
      const other = byId.get(n.from === item.id ? n.to : n.from);
      go(n.id, relationName(n));
      if (other && other.id !== a.case.root_goal) go(other.id, `${other.id}: ${other.statement}`);
    }
  }
  if (related.childElementCount) properties.append(el("h3", "Connections"), related);
  if (item.away) properties.append(el("p", `References ${item.away.module}${item.away.goal ? ":" + item.away.goal : ""}`));
  if (item.pcx_claim) properties.append(el("p", `PCX claim: ${item.pcx_claim}`));
  const identity = el("details", null, "case-identity");
  identity.append(el("summary", "Case source and revision"), el("p", a.case.subject),
    el("p", ui.doc, "binding"), el("p", a.sha256, "binding"));
  for (const m of a.case.modules) identity.append(el("p", `${m.id}: ${m.title}`));
  if (a.case.revision.predecessor_sha256) identity.append(el("p", `Predecessor: ${a.case.revision.predecessor_sha256}`, "binding"));
  properties.append(identity);
  if (ui.justSaved) {
    receipt(properties);
    const saved = properties.querySelector(".save-receipt");
    if (saved) properties.prepend(saved);
  }
  properties.scrollTop = 0;
}
function argumentForm(item, mode) {
  const a = view.argument, form = el("form"), controls = el("div", null, "tools");
  form.dataset.revision = view.revision;
  const labels = {add:"Add element", update:`Edit ${item.id}`, connect:"Connect elements", move:`Move ${item.id}`, point:`Claim point on ${item.id}`, remove:`Remove ${item.id}`, module:"Modules", ask:"Ask agent"};
  labels.challenge = `Challenge ${item.id}`;
  const heading = el("h2", labels[mode]);
  heading.tabIndex = -1;
  properties.replaceChildren(heading,
    el("p", item.statement ? `${item.id}: ${item.statement}` : relationName(item), "selected-text"), form);
  const close = () => {
    if (ui.argumentDraft && !confirm(mode === "ask" ? "Discard this request?" : "Discard the unsent changes?")) return;
    inspectArgument(item.id);
    properties.querySelector("select").focus();
  };
  caseNotice.textContent = "";
  const input = (label, value = "", multiline = false, region = form) => {
    const n = el(multiline ? "textarea" : "input");
    n.value = value;
    n.required = true;
    region.append(field(label, n));
    return n;
  };
  const choices = (label, values, initial, region = form) => {
    const pairs = values.map(v => Array.isArray(v) ? v : [v, words(v)]);
    const n = select(label, pairs, initial ?? pairs[0]?.[0], () => {});
    region.append(field(label, n));
    return n;
  };
  const checkbox = (label, checked) => {
    const n = el("input");
    n.type = "checkbox";
    n.checked = !!checked;
    form.append(field(label, n));
    return n;
  };
  const nodes = a.nodes.map(n => [n.id, `${n.id}: ${n.statement}`]);
  const targets = [...nodes, ...a.links.map(l => [l.id, relationName(l)])];
  const kinds = ["goal", "strategy", "context", "assumption", "justification", "solution", "module", "away_goal"];
  const relations = ["supported_by", "in_context_of", "challenges"];
  const parent = item.statement ? item.id : item.from;
  const modules = [["", "No module"], ...a.case.modules.map(m => [m.id, `${m.id}: ${m.title}`])];
  let change, selection, request;
  if (mode === "challenge") {
    form.append(el("p", `Add a counter-goal that challenges ${item.id}. State how the claim, evidence or inference could fail.`));
    const id = input("Counter-goal ID"), link = input("Challenge relation ID");
    const statement = input("Objection", "", true);
    change = () => ({op:"add", id:id.value, link:link.value, statement:statement.value,
      parent:item.id, kind:"goal", claim_kind:"hypothesis", relation:"challenges"});
  } else if (mode === "add" || mode === "update") {
    const add = mode === "add", kind = add ? choices("Kind", kinds) : null;
    const id = add ? input("Element ID") : null;
    const statement = input("Statement", add ? "" : item.statement, true);
    const module = choices("In module", modules, add ? "" : item.module || "");
    const extra = el("div", null, "argument-fields");
    form.append(extra);
    let claim, reference, goal, evidence, relation;
    function fields() {
      extra.replaceChildren();
      claim = reference = goal = evidence = null;
      const type = kind?.value || item.kind;
      if (type === "goal") claim = choices("Claim kind", ["design_goal", "hypothesis", "observed", "formal"], add ? null : item.claim_kind, extra);
      if (["module", "away_goal"].includes(type)) reference = input("Referenced module", add ? "" : item.away.module, false, extra);
      if (type === "away_goal") goal = input("Referenced goal", add ? "" : item.away.goal, false, extra);
      if (add && type === "solution") {
        extra.append(el("p", "Bind an existing file relative to the case. Its SHA-256 must match."));
        evidence = {
          path: input("Evidence file", "", false, extra), sha256: input("Digest (sha256:…)", "", false, extra),
          kind: choices("Evidence kind", ["observed", "formal", "design", "research", "synthetic", "review"], null, extra),
          dimension: choices("Dimension", ["observed_execution", "formally_proved", "evidence_linked", "schema_validated", "independently_reviewed"], null, extra),
          class: choices("Evidence class", ["technical_check", "design_record", "human_review"], null, extra),
          property: input("Property checked", "", false, extra),
        };
        evidence.class.onchange = () => {
          evidence.property.disabled = evidence.class.value !== "technical_check";
          evidence.property.parentElement.hidden = evidence.property.disabled;
        };
      }
    }
    fields();
    if (add) {
      relation = choices("Relation", [["", "Automatic support or context"], ...relations]);
      const anchor = choices("Parent or challenge target", targets, item.id);
      const link = input("Relation ID");
      kind.onchange = fields;
      change = () => ({op:mode, id:id.value, kind:kind.value, statement:statement.value, module:module.value || undefined,
        parent:anchor.value, link:link.value, relation:relation.value || undefined, claim_kind:claim?.value,
        away:reference && {module:reference.value, goal:goal?.value},
        evidence:evidence && Object.fromEntries(Object.entries(evidence).filter(([,n]) => !n.disabled).map(([k,n]) => [k,n.value]))});
    } else {
      const state = choices("Recorded status", [["", "Keep current unless support changes"], "planned", "in_progress", "challenged", "unknown", "not_run"]);
      const uninstantiated = checkbox("Uninstantiated", item.uninstantiated);
      change = () => ({op:mode, id:item.id, statement:statement.value, module:module.value, claim_kind:claim?.value,
        uninstantiated:uninstantiated.checked, status:state.value || undefined, away:reference && {module:reference.value, goal:goal?.value}});
    }
  } else if (mode === "connect" || mode === "move") {
    const create = mode === "connect";
    const id = create ? input("Relation ID") : null;
    const kind = create ? choices("Relation", relations) : null;
    const from = choices("From", nodes, parent);
    const to = choices("To", targets, create ? undefined : item.to);
    form.append(el("p", "Challenges can target a relation. Move an existing relation to reparent without detaching its child."));
    change = () => ({op:mode, id:id?.value ?? item.id, kind:kind?.value, from:from.value, to:to.value});
  } else if (mode === "point") {
    const point = input("Point ID", item.claim_point?.id);
    const confidence = choices("Confidence goal", a.nodes.filter(n => ["goal", "away_goal"].includes(n.kind) && n.id !== a.case.root_goal).map(n => [n.id,n.id]), item.claim_point?.confidence);
    if (!confidence.options.length) form.append(el("p", "Add a non-root goal or away goal first."));
    if (item.kind === "supported_by") form.append(el("p", "The point spans every support relation from this goal."));
    change = () => ({op:mode, id:item.id, point:{id:point.value, confidence:confidence.value}});
    if (item.claim_point) controls.append(button("Clear point", () => previewArgument({changes:[{op:mode,id:item.id,point:null}]})));
  } else if (mode === "module") {
    const existing = choices("Declaration", [["", "New module"], ...modules.slice(1)]);
    const id = input("Module ID"), title = input("Module title");
    const remove = button("Remove module", () => previewArgument({changes:[{op:"remove_module",id:id.value}]}));
    remove.hidden = true;
    controls.append(remove);
    existing.onchange = () => {
      id.value = existing.value;
      id.readOnly = !!existing.value;
      title.value = a.case.modules.find(m => m.id === existing.value)?.title || "";
      remove.hidden = !existing.value;
    };
    change = () => ({op:mode,id:id.value,title:title.value});
  } else if (mode === "remove") {
    form.append(el("p", "Review the incident relations below. Move any dependent elements or challenges before removing their target."));
    for (const l of a.links.filter(l => l.from === item.id || l.to === item.id))
      form.append(button(relationName(l), () => argumentForm(l,"move")));
    const refs = [...a.nodes,...a.links].filter(n => n.claim_point?.confidence === item.id);
    for (const n of refs) form.append(button(`Retarget ${n.claim_point.id} on ${n.id}`, () => argumentForm(n,"point")));
    const clear = refs.length && checkbox("Remove confidence references", false);
    const group = el("details"), also = el("div", null, "argument-fields");
    group.append(el("summary", "Remove dependent elements together"), el("p", "Select only the elements you also want to remove. The preview lists every affected relation."), also);
    for (const n of a.nodes) {
      if (n.id === item.id || n.id === a.case.root_goal) continue;
      const check = el("input");
      check.type = "checkbox";
      check.value = n.id;
      also.append(field(`${n.id}: ${n.statement}`, check));
    }
    if (also.childElementCount) form.append(group);
    change = () => [
      ...[...also.querySelectorAll("input:checked")].map(n => ({op:mode, id:n.value})),
      {op:mode,id:item.id, clear_confidence:!!clear?.checked},
    ];
  } else {
    form.className = "agent-form";
    const scope = el("div", null, "agent-scope");
    scope.append(el("strong", `Entire case, revision ${a.case.revision.number}`),
      el("p", ui.doc, "meta"),
      el("p", "ACP sends the whole case, including file paths and digests, its SHA-256 and your request. It does not attach evidence files or review remarks. The harness may use a remote provider."),
      el("p", a.sha256, "binding"));
    if (view.settings.enable_mcp)
      scope.append(el("p", "The agent can also read workspace data through " + view.mcp_servers.join(", ") + ".", "attention"));
    form.append(scope, el("p", "Request a preview of 1–16 edits (64 KiB maximum). The agent cannot bind evidence, grant support, settle challenges or judge the case.", "agent-outcome"));
    selectionFields(form, view.settings, view.settings.defaults, v => selection = v);
    request = input("Request", "", true);
    request.placeholder = `Name ${item.id} here to focus the request on it.`;
    requestLimits(form, request);
  }
  const submit = el("button", request ? "Request preview" : "Preview changes", "primary");
  submit.disabled = !!request && !selection;
  const cancel = button("Cancel", close);
  cancel.dataset.cancel = "";
  controls.append(submit, cancel);
  form.append(controls, caseNotice);
  form.oninput = () => ui.argumentDraft = true;
  form.onsubmit = e => {
    e.preventDefault();
    previewArgument(request ? {request:request.value, selection} : {changes:[].concat(change())});
  };
  properties.scrollTop = 0;
  if (request) heading.focus({preventScroll:true});
  else form.querySelector("input:not(details:not([open]) *),select,textarea,summary,button:not([hidden])")?.focus();
}
async function previewArgument(payload) {
  if (waiting || busy) return;
  const agent = !!payload.selection;
  const form = properties.querySelector("form");
  if (Number(form.dataset.revision) !== view.revision) {
    caseNotice.textContent = "The review changed. Cancel and reopen this form on the current revision.";
    return;
  }
  form.inert = true;
  caseNotice.textContent = "";
  if (agent) setWaiting(payload.selection, `case revision ${view.argument.case.revision.number}`);
  busy = true;
  $("history-tools").inert = true;
  try {
    const proposal = await post({type:agent ? "ask_argument" : "preview_argument", ...payload});
    if (proposal.revision !== view.revision || !form.isConnected) {
      status("Review changed. Open the current case and request a new preview.", "error");
      return;
    }
    $("reload").hidden = true;
    status("Preview ready in Argument. No changes applied.");
    casePreview = proposal;
    ui.argumentDraft = true;
    const list = el("ol");
    for (const text of proposal.changes) list.append(el("li", text));
    const a = view.argument;
    const comparison = el("div", null, "case-comparison");
    for (const [label, impact] of [["Current", a.impact], ["Proposed", proposal.impact]]) {
      comparison.append(el("strong", label), impactLine(impact, a.case.root_goal));
    }
    const apply = button("Apply changes", async () => {
      if (busy) return;
      if (await act({type:"apply_argument",preview:proposal.preview})) {
        status("Applied to the working case. Check the result before saving.");
        properties.querySelector("select")?.focus();
      } else {
        caseNotice.textContent = feedback.textContent;
        caseNotice.scrollIntoView({block:"nearest"});
      }
    }, "primary");
    const dismiss = button("Dismiss", async () => {
      if (busy) return;
      busy = true;
      apply.disabled = dismiss.disabled = true;
      try {
        await post({type:"dismiss_argument",preview:proposal.preview});
        if (casePreview === proposal) status("Preview dismissed");
      } catch (e) {
        if (e.code !== "review_revision") {
          caseNotice.textContent = e.message;
          return;
        }
      } finally {
        busy = false;
        apply.disabled = dismiss.disabled = false;
      }
      if (casePreview !== proposal) return;
      casePreview = null;
      inspectArgument(caseSelected);
      properties.querySelector("select").focus();
    });
    const heading = el("h2", "Preview changes", "preview-heading");
    heading.tabIndex = -1;
    properties.replaceChildren(heading, el("p", `${a.case.title}, revision ${a.case.revision.number}. The diagram still shows the current case.`));
    if (agent) {
      const origin = el("details", null, "answer-source");
      origin.append(el("summary", "Request and case digest"), el("p", payload.request), el("p", a.sha256, "binding"));
      if (proposal.tools?.length) origin.append(el("p", "MCP tools consulted: " + proposal.tools.join(", "), "meta consulted"));
      properties.append(el("p", `${proposal.agent}: ${agentLabel(payload.selection)}`, "meta"), origin);
    } else properties.append(el("p", "Manual edit", "meta"));
    properties.append(comparison, el("h3", `Changes to review (${proposal.changes.length})`), list,
      el("p", "Apply records one undoable edit. Save creates a review revision. Neither writes the case file or records a judgment.", "meta"),
      apply, dismiss, caseNotice);
    properties.scrollTop = 0;
    if (ui.shaping) heading.focus({preventScroll:true});
  } catch (e) {
    caseNotice.textContent = `Preview unavailable: ${e.message}`;
    status(caseNotice.textContent, "error");
    caseNotice.scrollIntoView({block:"nearest"});
    if (e.code === "file_changed") {
      outside = {document:ui.doc,message:e.message};
      writeRegion = detail;
      ui.justSaved = true;
      toggleArgument(false);
      showDetail();
    }
  } finally {
    form.inert = false;
    if (agent) setWaiting(null);
    busy = false;
    $("history-tools").inert = false;
  }
}
