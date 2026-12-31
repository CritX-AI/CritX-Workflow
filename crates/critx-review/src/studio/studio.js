// SPDX-License-Identifier: Apache-2.0
"use strict";
const $ = (id) => document.getElementById(id);
const el = (tag, text, cls) => {
  const n = document.createElement(tag);
  if (text != null) n.textContent = text;
  if (cls) n.className = cls;
  return n;
};
// Carbon, IBM Corp. 2016, 2023 (Apache-2.0). Inline symbols keep the replay offline.
const glyphs = {
  Undo: '<path d="M20 6H7.83l3.58-3.59L10 1l-6 6 6 6 1.41-1.41L7.83 8H20a8 8 0 0 1 0 16h-8v2h8a10 10 0 0 0 0-20Z"/>',
  Redo: '<path d="M12 6h12.17l-3.58-3.59L22 1l6 6-6 6-1.41-1.41L24.17 8H12a8 8 0 0 0 0 16h8v2h-8a10 10 0 0 1 0-20Z"/>',
  Save: '<path fill-rule="evenodd" d="M4 2h18l8 8v18a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2Zm0 2v24h4V16h16v12h4V11l-7-7h-1v6H8V4H4Zm6 0v4h8V4Zm0 14v10h12V18Z"/>',
  Appearance: '<path d="M16 2a14 14 0 1 0 0 28 14 14 0 0 0 0-28zm0 26V4a12 12 0 0 1 0 24z"/>',
  "Ask agent": "<path d=\"M6,21V20H4v1a7,7,0,0,0,7,7h3V26H11A5,5,0,0,1,6,21Z\" transform=\"translate(0)\"/><path d=\"M24,11v1h2V11a7,7,0,0,0-7-7H16V6h3A5,5,0,0,1,24,11Z\" transform=\"translate(0)\"/><path d=\"M11,11H5a3,3,0,0,0-3,3v2H4V14a1,1,0,0,1,1-1h6a1,1,0,0,1,1,1v2h2V14A3,3,0,0,0,11,11Z\" transform=\"translate(0)\"/><path d=\"M8,10A4,4,0,1,0,4,6,4,4,0,0,0,8,10ZM8,4A2,2,0,1,1,6,6,2,2,0,0,1,8,4Z\" transform=\"translate(0)\"/><path d=\"M27,25H21a3,3,0,0,0-3,3v2h2V28a1,1,0,0,1,1-1h6a1,1,0,0,1,1,1v2h2V28A3,3,0,0,0,27,25Z\" transform=\"translate(0)\"/><path d=\"M20,20a4,4,0,1,0,4-4A4,4,0,0,0,20,20Zm6,0a2,2,0,1,1-2-2A2,2,0,0,1,26,20Z\" transform=\"translate(0)\"/>",
  "Agent settings": "<path d=\"M27,16.76c0-.25,0-.5,0-.76s0-.51,0-.77l1.92-1.68A2,2,0,0,0,29.3,11L26.94,7a2,2,0,0,0-1.73-1,2,2,0,0,0-.64.1l-2.43.82a11.35,11.35,0,0,0-1.31-.75l-.51-2.52a2,2,0,0,0-2-1.61H13.64a2,2,0,0,0-2,1.61l-.51,2.52a11.48,11.48,0,0,0-1.32.75L7.43,6.06A2,2,0,0,0,6.79,6,2,2,0,0,0,5.06,7L2.7,11a2,2,0,0,0,.41,2.51L5,15.24c0,.25,0,.5,0,.76s0,.51,0,.77L3.11,18.45A2,2,0,0,0,2.7,21L5.06,25a2,2,0,0,0,1.73,1,2,2,0,0,0,.64-.1l2.43-.82a11.35,11.35,0,0,0,1.31.75l.51,2.52a2,2,0,0,0,2,1.61h4.72a2,2,0,0,0,2-1.61l.51-2.52a11.48,11.48,0,0,0,1.32-.75l2.42.82a2,2,0,0,0,.64.1,2,2,0,0,0,1.73-1L29.3,21a2,2,0,0,0-.41-2.51ZM25.21,24l-3.43-1.16a8.86,8.86,0,0,1-2.71,1.57L18.36,28H13.64l-.71-3.55a9.36,9.36,0,0,1-2.7-1.57L6.79,24,4.43,20l2.72-2.4a8.9,8.9,0,0,1,0-3.13L4.43,12,6.79,8l3.43,1.16a8.86,8.86,0,0,1,2.71-1.57L13.64,4h4.72l.71,3.55a9.36,9.36,0,0,1,2.7,1.57L25.21,8,27.57,12l-2.72,2.4a8.9,8.9,0,0,1,0,3.13L27.57,20Z\"/><path d=\"M16,22a6,6,0,1,1,6-6A5.94,5.94,0,0,1,16,22Zm0-10a3.91,3.91,0,0,0-4,4,3.91,3.91,0,0,0,4,4,3.91,3.91,0,0,0,4-4A3.91,3.91,0,0,0,16,12Z\"/>",
  "Diagram context": "<path d=\"M12 2h8v8h-3v5h10v7h3v8h-8v-8h3v-5h-8v5h3v8h-8v-8h3v-5H7v5h3v8H2v-8h3v-7h10v-5h-3ZM14 4v4h4V4ZM4 24v4h4v-4Zm10 0v4h4v-4Zm10 0v4h4v-4Z\" fill-rule=\"evenodd\"/>",
  "Judge": "<path d=\"M16,30A14,14,0,1,1,30,16,14,14,0,0,1,16,30ZM16,4A12,12,0,1,0,28,16,12,12,0,0,0,16,4Z\"/><path d=\"M14 21.4 8.6 16l1.4-1.4 4 4 8-8 1.4 1.4Z\"/>",
  "Source": "<path d=\"M31 16 24 23 22.59 21.59 28.17 16 22.59 10.41 24 9 31 16z\"/><path d=\"M1 16 8 9 9.41 10.41 3.83 16 9.41 21.59 8 23 1 16z\"/><path d=\"M5.91 15H26.080000000000002V17H5.91z\" transform=\"rotate(-75 15.996 16)\"/>",
  "Structured": "<path d=\"M16 2 1 10l15 8 15-8Zm0 2.27L26.75 10 16 15.73 5.25 10Z\" fill-rule=\"evenodd\"/><path d=\"M2.47 14.87 16 22.09l13.53-7.22.94 1.76L16 24.35 1.53 16.63Zm0 6L16 28.09l13.53-7.22.94 1.76L16 30.35 1.53 22.63Z\"/>",
};
function icon(name) {
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.setAttribute("viewBox", "0 0 32 32");
  svg.setAttribute("aria-hidden", "true");
  svg.classList.add("control-icon");
  svg.innerHTML = glyphs[name];
  return svg;
}
function button(text, fn, cls) {
  const b = el("button", text, cls);
  if (Object.hasOwn(glyphs, text)) b.prepend(icon(text));
  b.type = "button";
  b.onclick = fn;
  const key = {
    "Accept as-is": "A",
    "Reject…": "R",
    "Defer…": "D",
    Comment: "C",
    "Edit text": "E",
    "Ask agent": "G",
    Next: "J",
    Previous: "K",
  }[text];
  if (key) {
    b.setAttribute("aria-keyshortcuts", key);
    b.title = `${text} (${key})`;
  }
  return b;
}
function select(label, options, value, fn) {
  const s = el("select");
  s.setAttribute("aria-label", label);
  for (const [id, name] of options) s.add(new Option(name, id));
  s.value = value;
  s.onchange = () => fn(s.value);
  return s;
}
function field(label, n) {
  const l = el("label", label);
  l.append(n);
  return l;
}
const ui = {
  doc: null,
  target: "document",
  remark: null,
  filter: "all",
  batch: null,
  mode: null,
  reverting: null,
  tab: "queue",
};
const drafts = new Map();
let formSubmission = null;
let view,
  busy = false,
  waiting = false,
  saveAfter = false;
const main = $("workspace"),
  draft = $("blocks"),
  feedback = $("feedback");
main.replaceChildren();
main.className = "desk";
function pane(id, title) {
  const p = el("section");
  p.id = id;
  const h = el("h2", title);
  h.id = id + "-title";
  p.setAttribute("aria-labelledby", h.id);
  p.append(h);
  main.append(p);
  return p;
}
const queue = pane("queue", "Remarks"),
  paper = pane("paper", "Draft"),
  inspector = pane("inspector", "Selection"),
  timeline = pane("timeline", "History");
paper.firstChild.id = "draft-heading";
paper.setAttribute("aria-labelledby", "draft-heading");
paper.firstChild.tabIndex = -1;
paper.append(draft);
const filters = el("div", null, "filters-bar"),
  list = el("div"),
  detail = el("div"),
  events = el("div");
const progress = el("div", null, "progress"),
  units = el("details"),
  tabs = el("nav", null, "phone-tabs");
const tabNames = {
  queue: "Remarks",
  inspector: "Selected",
  timeline: "History",
};
function showTab(id) {
  ui.tab = id;
  main.dataset.tab = id;
  for (const b of tabs.children)
    b.setAttribute("aria-pressed", String(b.dataset.tab === id));
}
for (const [id, label] of Object.entries(tabNames)) {
  const b = button(label, () => showTab(id));
  b.dataset.tab = id;
  tabs.append(b);
}
main.append(tabs);
showTab("queue");
const navigatorPane = el("nav", null, "package-nav"),
  search = el("input"),
  totals = el("p", null, "package-progress"),
  chips = el("div", null, "file-filters"),
  tree = el("div", null, "file-tree");
navigatorPane.setAttribute("aria-label", "Package navigator");
navigatorPane.hidden = true;
search.type = "search";
search.placeholder = "Search paths";
search.setAttribute("aria-label", search.placeholder);
const expanded = new Set();
let fileFilter = "All", matching = [], treeView, treePath;
for (const label of ["All", "Changed", "Remarks", "Unjudged"]) {
  chips.append(button(label, () => {
    fileFilter = label;
    drawFiles();
  }));
}
search.oninput = drawFiles;
navigatorPane.append(el("h2", "Package navigator"), totals, search, chips, tree);
queue.prepend(navigatorPane);
queue.append(progress, filters, list, units);
inspector.append(detail);
timeline.append(events);
const brand = document.querySelector(".brand");
const replaying = typeof globalThis.reviewStudioTransport === "function";
const root = document.documentElement;
const systemLight = matchMedia("(prefers-color-scheme: light)");
function setTheme(mode) {
  root.dataset.appearance = mode;
  root.dataset.theme = mode === "system" ? (systemLight.matches ? "light" : "dark") : mode;
}
function preference(name, value) {
  if (!replaying) {
    try { localStorage.setItem("critx-review-" + name, value); } catch {}
  }
}
setTheme(root.dataset.appearance || (replaying ? "dark" : "system"));
systemLight.addEventListener("change", () => {
  if (root.dataset.appearance === "system") setTheme("system");
});
root.dataset.context ||= "hephaestus";
// Original R1 and release marks, drawn inline without external references.
brand.innerHTML = `
  <svg aria-hidden="true" class="r1 silver" viewBox="0 0 128 128"><defs>
    <mask id="critx-r1-symbol-silver-joints" maskUnits="userSpaceOnUse" maskContentUnits="userSpaceOnUse" x="0" y="0" width="128" height="128" mask-type="luminance">
      <rect width="128" height="128" fill="white"/>
      <path d="M0 64H128 M71.302944 14L87.302944 30 M87.302944 98L71.302944 114" fill="none" stroke="black" stroke-width="2.4" stroke-linecap="square"/>
    </mask>
    <linearGradient id="critx-r1-symbol-silver-metal" gradientUnits="userSpaceOnUse" x1="24" y1="14" x2="100" y2="114">
      <stop offset="0" stop-color="#e0e5eb" />
      <stop offset="0.48" stop-color="#c3cbd5" />
      <stop offset="1" stop-color="#aeb9c6" />
    </linearGradient>
  </defs>
  <g mask="url(#critx-r1-symbol-silver-joints)">
    <path d="M34 14H69.605887L85.605887 30H42L30 42V63.6H14V34Z" fill="url(#critx-r1-symbol-silver-metal)" />
  </g>
  <g mask="url(#critx-r1-symbol-silver-joints)">
    <path d="M73 14H106L108 16V28L106 30H89Z" fill="url(#critx-r1-symbol-silver-metal)" />
    <g><path d="M58 41H75L83 52.151515L91 41H108L91.786957 63.6H74.213043Z" fill="url(#critx-r1-symbol-silver-metal)" /></g>
  </g>
  <g mask="url(#critx-r1-symbol-silver-joints)">
    <path d="M89 98H106L108 100V112L106 114H73Z" fill="url(#critx-r1-symbol-silver-metal)" />
    <g><path d="M74.213043 64.4H91.786957L108 87H91L83 75.848485L75 87H58Z" fill="url(#critx-r1-symbol-silver-metal)" /></g>
  </g>
  <g mask="url(#critx-r1-symbol-silver-joints)">
    <path d="M14 64.4H30V86L42 98H85.605887L69.605887 114H34L14 94Z" fill="url(#critx-r1-symbol-silver-metal)" />
  </g>
</svg>
  <svg aria-hidden="true" class="r1 paper" viewBox="0 0 1024 1024"><rect width="100%" height="100%" fill="#EDF0F2"/><g transform="translate(102.08 81.92) scale(6.72)">
  <defs>
    <mask id="critx-r1-profile-paper-joints" maskUnits="userSpaceOnUse" maskContentUnits="userSpaceOnUse" x="0" y="0" width="128" height="128" mask-type="luminance">
      <rect width="128" height="128" fill="white"/>
      <path d="M0 64H128 M71.302944 14L87.302944 30 M87.302944 98L71.302944 114" fill="none" stroke="black" stroke-width="2.4" stroke-linecap="square"/>
    </mask>
  </defs>
  <g mask="url(#critx-r1-profile-paper-joints)">
    <path d="M34 14H69.605887L85.605887 30H42L30 42V63.6H14V34Z" fill="#171B20" />
  </g>
  <g mask="url(#critx-r1-profile-paper-joints)">
    <path d="M73 14H106L108 16V28L106 30H89Z" fill="#171B20" />
    <g><path d="M58 41H75L83 52.151515L91 41H108L91.786957 63.6H74.213043Z" fill="#171B20" /></g>
  </g>
  <g mask="url(#critx-r1-profile-paper-joints)">
    <path d="M89 98H106L108 100V112L106 114H73Z" fill="#171B20" />
    <g><path d="M74.213043 64.4H91.786957L108 87H91L83 75.848485L75 87H58Z" fill="#171B20" /></g>
  </g>
  <g mask="url(#critx-r1-profile-paper-joints)">
    <path d="M14 64.4H30V86L42 98H85.605887L69.605887 114H34L14 94Z" fill="#171B20" />
  </g>
</g></svg>
  <strong>Review Studio</strong>
  <label class="lens">
  <svg aria-hidden="true" class="hephaestus" viewBox="0 0 96 96"><defs><mask id="hephaestus-mono-hephaestus-animated-cuts" maskUnits="userSpaceOnUse" x="0" y="0" width="96" height="96"><rect width="96" height="96" fill="white"/><g fill="none" stroke="black" stroke-linecap="round"><path d="M15 61H64L81 49" stroke-width="1.8"/><path d="M43 70L45.5 79M53 70L50.5 79" stroke-width="1.6"/></g><circle cx="28" cy="64" r="1" fill="black"/><circle cx="60" cy="64" r="1" fill="black"/></mask><mask id="hephaestus-mono-hephaestus-mono-flame-cut"><rect width="96" height="96" fill="white"/><path d="M 46 29 C 46 39 56 42 54 49 C 53 52 50 54 47 55 C 40 54 36 50 38 45 C 40 40 45 38 46 29 Z" fill="black"/></mask></defs><g fill="none" stroke-linecap="round" stroke-linejoin="round" fill-opacity="1" stroke="none" stroke-width="1px" stroke-opacity="1" stroke-miterlimit="4" stroke-dasharray="none" stroke-dashoffset="0px" fill-rule="nonzero" clip-rule="nonzero" class="projection-art"><g><path id="hephaestus-mono-hephaestus-animated-flame" fill="currentColor" d="M 49 6 C 46 17 55 21 61 29 C 69 40 64 49 55 54 C 53 55 50 55 48 55 C 44 55 41 55 38 54 C 27 50 23 42 26 33 C 28 25 34 21 35 14 C 42 20 42 26 41 30 C 49 25 43 16 49 6 Z" mask="url(#hephaestus-mono-hephaestus-mono-flame-cut)"/></g><path stroke="currentColor" stroke-width="1.5px" d="M 23 91 H 73"/><g data-logo-part="metal"><g mask="url(#hephaestus-mono-hephaestus-animated-cuts)"><path fill="currentColor" d="M 10 56 H 62 C 67 56 72 46 87 45 L 85 52 L 68 67 H 58 L 55 78 L 55 80 L 58 81 H 65 L 68 87 H 28 L 31 81 H 38 L 41 80 L 41 78 L 38 67 H 25 L 10 61 Z"/></g></g></g></svg>
  <svg aria-hidden="true" class="ares" viewBox="0 0 160 160"><defs/><g fill="none" fill-opacity="1" stroke="currentColor" stroke-width="1px" stroke-opacity="1" stroke-linecap="round" stroke-linejoin="round" stroke-miterlimit="4" stroke-dasharray="none" stroke-dashoffset="0px" fill-rule="nonzero" clip-rule="nonzero" class="projection-art"><g stroke-width="0.54px" opacity="0.55"><path d="M 37.64 54.17 L 36.14 58.1 L 35.39 62.34 L 35.45 66.81 L 36.35 71.43 L 38.13 76.1 L 40.78 80.74 L 44.29 85.25 L 48.63 89.54 L 53.73 93.51 L 59.53 97.07 L 65.92 100.14 L 72.78 102.66 L 80 104.57 L 87.43 105.82 L 94.91 106.39 L 102.3 106.26 L 109.44 105.44 L 116.17 103.96 L 122.34 101.84 L 127.82 99.15 L 132.49 95.96 L 136.23 92.35 L 138.97 88.42 L 140.64 84.27 L 141.2 80"/><path d="M 37.36 59.61 L 36.14 63.58 L 35.67 67.78 L 35.99 72.13 L 37.13 76.57 L 39.1 80.99 L 41.89 85.32 L 45.47 89.48 L 49.8 93.36 L 54.82 96.91 L 60.45 100.03 L 66.6 102.67 L 73.16 104.76 L 80 106.26 L 87 107.13 L 94.02 107.35 L 100.92 106.93 L 107.56 105.86 L 113.8 104.18 L 119.51 101.91 L 124.57 99.13 L 128.86 95.88 L 132.31 92.26 L 134.82 88.34 L 136.35 84.22 L 136.87 80"/><path d="M 36.14 69.05 L 35.95 73.21 L 36.54 77.46 L 37.92 81.7 L 40.07 85.88 L 42.99 89.9 L 46.64 93.7 L 50.97 97.19 L 55.9 100.31 L 61.37 102.99 L 67.28 105.19 L 73.53 106.85 L 80 107.94 L 86.58 108.43 L 93.13 108.31 L 99.54 107.59 L 105.68 106.28 L 111.43 104.4 L 116.68 101.99 L 121.31 99.1 L 125.24 95.81 L 128.38 92.17 L 130.67 88.26 L 132.06 84.18 L 132.53 80"/><path d="M 36.14 74.53 L 36.23 78.65 L 37.09 82.78 L 38.7 86.84 L 41.04 90.76 L 44.1 94.48 L 47.81 97.92 L 52.13 101.01 L 56.99 103.71 L 62.29 105.96 L 67.97 107.71 L 73.9 108.94 L 80 109.62 L 86.15 109.73 L 92.24 109.28 L 98.16 108.26 L 103.81 106.69 L 109.07 104.62 L 113.85 102.06 L 118.05 99.08 L 121.61 95.73 L 124.45 92.07 L 126.52 88.18 L 127.77 84.13 L 128.19 80"/><path d="M 36.52 84.09 L 37.63 88.1 L 39.48 91.98 L 42.02 95.65 L 45.2 99.06 L 48.99 102.14 L 53.3 104.84 L 58.07 107.11 L 63.22 108.92 L 68.65 110.24 L 74.28 111.04 L 80 111.3 L 85.72 111.04 L 91.35 110.24 L 96.78 108.92 L 101.93 107.11 L 106.7 104.84 L 111.01 102.14 L 114.8 99.06 L 117.98 95.65 L 120.52 91.98 L 122.37 88.1 L 123.48 84.09 L 123.86 80"/><path d="M 36.8 89.52 L 38.18 93.42 L 40.26 97.12 L 42.99 100.54 L 46.31 103.63 L 50.16 106.36 L 54.47 108.66 L 59.15 110.51 L 64.14 111.88 L 69.33 112.76 L 74.65 113.13 L 80 112.99 L 85.3 112.34 L 90.46 111.2 L 95.41 109.59 L 100.05 107.53 L 104.33 105.05 L 108.18 102.21 L 111.54 99.03 L 114.36 95.57 L 116.59 91.89 L 118.21 88.02 L 119.2 84.04 L 119.53 80"/><path d="M 37.08 94.96 L 38.73 98.75 L 41.04 102.26 L 43.96 105.43 L 47.41 108.21 L 51.33 110.58 L 55.63 112.48 L 60.24 113.91 L 65.06 114.85 L 70.01 115.28 L 75.02 115.22 L 80 114.67 L 84.87 113.64 L 89.57 112.16 L 94.03 110.25 L 98.18 107.94 L 101.97 105.27 L 105.35 102.28 L 108.28 99.01 L 110.73 95.5 L 112.67 91.79 L 114.06 87.94 L 114.91 84 L 115.19 80"/><path d="M 39.27 104.07 L 41.82 107.39 L 44.93 110.31 L 48.52 112.79 L 52.51 114.8 L 56.8 116.31 L 61.32 117.31 L 65.98 117.81 L 70.7 117.81 L 75.39 117.32 L 80 116.35 L 84.45 114.95 L 88.68 113.12 L 92.65 110.91 L 96.3 108.36 L 99.6 105.49 L 102.52 102.36 L 105.03 98.98 L 107.1 95.42 L 108.74 91.7 L 109.91 87.86 L 110.62 83.95 L 110.86 80"/><path d="M 39.82 109.39 L 42.6 112.53 L 45.9 115.2 L 49.63 117.37 L 53.68 119.02 L 57.97 120.13 L 62.4 120.71 L 66.9 120.77 L 71.38 120.33 L 75.77 119.41 L 80 118.04 L 84.02 116.25 L 87.79 114.08 L 91.27 111.58 L 94.42 108.78 L 97.23 105.71 L 99.69 102.43 L 101.77 98.96 L 103.48 95.34 L 104.81 91.61 L 105.76 87.78 L 106.33 83.91 L 106.52 80"/><path d="M 35.39 66.11 L 35.68 69.17 L 35.96 72.22 L 36.25 75.27 L 36.54 78.33 L 36.83 81.38 L 37.12 84.44 L 37.41 87.49 L 37.7 90.55 L 37.99 93.6 L 38.28 96.65 L 38.57 99.71 L 38.86 102.76 L 39.15 105.82 L 39.44 108.87"/><path d="M 42.57 83.2 L 43.23 85.7 L 43.88 88.21 L 44.54 90.72 L 45.2 93.23 L 45.86 95.74 L 46.51 98.25 L 47.17 100.76 L 47.83 103.27 L 48.49 105.78 L 49.14 108.29 L 49.8 110.79 L 50.46 113.3 L 51.12 115.81 L 51.77 118.32"/><path d="M 60.95 97.82 L 61.45 99.46 L 61.95 101.09 L 62.45 102.73 L 62.95 104.36 L 63.45 106 L 63.95 107.63 L 64.45 109.27 L 64.95 110.9 L 65.45 112.54 L 65.94 114.18 L 66.44 115.81 L 66.94 117.45 L 67.44 119.08 L 67.94 120.72"/><path d="M 86.85 105.75 L 86.63 106.51 L 86.4 107.27 L 86.18 108.03 L 85.96 108.79 L 85.73 109.55 L 85.51 110.32 L 85.29 111.08 L 85.06 111.84 L 84.84 112.6 L 84.62 113.36 L 84.39 114.12 L 84.17 114.88 L 83.95 115.64 L 83.72 116.4"/><path d="M 113.64 104.61 L 112.39 104.77 L 111.15 104.94 L 109.9 105.1 L 108.65 105.27 L 107.41 105.43 L 106.16 105.6 L 104.92 105.76 L 103.67 105.93 L 102.42 106.09 L 101.18 106.26 L 99.93 106.42 L 98.69 106.59 L 97.44 106.75 L 96.19 106.92"/><path d="M 133.74 94.89 L 131.61 94.84 L 129.48 94.79 L 127.35 94.74 L 125.23 94.7 L 123.1 94.65 L 120.97 94.6 L 118.84 94.55 L 116.71 94.5 L 114.58 94.45 L 112.45 94.4 L 110.32 94.35 L 108.19 94.3 L 106.06 94.25 L 103.93 94.2"/></g><g stroke-width="0.92px" opacity="0.94"><path d="M 106.52 80 L 106.33 76.09 L 105.76 72.22 L 104.81 68.39 L 103.48 64.66 L 101.77 61.04 L 99.69 57.57 L 97.23 54.29 L 94.42 51.22 L 91.27 48.42 L 87.79 45.92 L 84.02 43.75 L 80 41.96 L 75.77 40.59 L 71.38 39.67 L 66.9 39.23 L 62.41 39.29 L 57.97 39.87 L 53.68 40.98 L 49.63 42.63 L 45.9 44.8 L 42.6 47.47 L 39.82 50.61 L 37.64 54.17"/><path d="M 110.86 80 L 110.62 76.05 L 109.91 72.14 L 108.74 68.3 L 107.1 64.58 L 105.03 61.02 L 102.52 57.64 L 99.6 54.51 L 96.3 51.64 L 92.65 49.09 L 88.68 46.88 L 84.45 45.05 L 80 43.65 L 75.39 42.68 L 70.7 42.19 L 65.98 42.19 L 61.32 42.69 L 56.8 43.69 L 52.51 45.2 L 48.52 47.21 L 44.93 49.69 L 41.82 52.61 L 39.27 55.93 L 37.36 59.61"/><path d="M 115.19 80 L 114.91 76 L 114.06 72.06 L 112.67 68.21 L 110.73 64.5 L 108.28 60.99 L 105.35 57.72 L 101.97 54.73 L 98.18 52.06 L 94.03 49.75 L 89.57 47.84 L 84.87 46.36 L 80 45.33 L 75.02 44.78 L 70.01 44.72 L 65.06 45.15 L 60.24 46.09 L 55.63 47.52 L 51.33 49.42 L 47.41 51.79 L 43.96 54.57 L 41.04 57.74 L 38.73 61.25 L 37.08 65.04 L 36.14 69.05"/><path d="M 119.53 80 L 119.2 75.96 L 118.21 71.98 L 116.59 68.11 L 114.36 64.43 L 111.54 60.97 L 108.18 57.79 L 104.33 54.95 L 100.05 52.47 L 95.41 50.41 L 90.46 48.8 L 85.3 47.66 L 80 47.01 L 74.65 46.87 L 69.33 47.24 L 64.14 48.12 L 59.15 49.49 L 54.47 51.34 L 50.16 53.64 L 46.31 56.37 L 42.99 59.46 L 40.26 62.88 L 38.18 66.58 L 36.8 70.48 L 36.14 74.53"/><path d="M 123.86 80 L 123.48 75.91 L 122.37 71.9 L 120.52 68.02 L 117.98 64.35 L 114.8 60.94 L 111.01 57.86 L 106.7 55.16 L 101.93 52.89 L 96.78 51.08 L 91.35 49.76 L 85.72 48.96 L 80 48.7 L 74.28 48.96 L 68.65 49.76 L 63.22 51.08 L 58.07 52.89 L 53.3 55.16 L 48.99 57.86 L 45.2 60.94 L 42.02 64.35 L 39.48 68.02 L 37.63 71.9 L 36.52 75.91 L 36.14 80 L 36.52 84.09"/><path d="M 128.19 80 L 127.77 75.87 L 126.52 71.82 L 124.45 67.93 L 121.61 64.27 L 118.05 60.92 L 113.85 57.94 L 109.07 55.38 L 103.81 53.31 L 98.16 51.74 L 92.24 50.72 L 86.15 50.27 L 80 50.38 L 73.9 51.06 L 67.97 52.29 L 62.29 54.04 L 56.99 56.29 L 52.13 58.99 L 47.81 62.08 L 44.1 65.52 L 41.04 69.24 L 38.7 73.16 L 37.09 77.22 L 36.23 81.35 L 36.14 85.47 L 36.8 89.52"/><path d="M 132.53 80 L 132.06 75.82 L 130.67 71.74 L 128.38 67.83 L 125.24 64.19 L 121.31 60.9 L 116.68 58.01 L 111.43 55.6 L 105.68 53.72 L 99.54 52.41 L 93.13 51.69 L 86.58 51.57 L 80 52.06 L 73.53 53.15 L 67.28 54.81 L 61.37 57.01 L 55.9 59.69 L 50.97 62.81 L 46.64 66.3 L 42.99 70.1 L 40.07 74.12 L 37.92 78.3 L 36.54 82.54 L 35.95 86.79 L 36.14 90.95 L 37.08 94.96"/><path d="M 136.87 80 L 136.35 75.78 L 134.82 71.66 L 132.31 67.74 L 128.86 64.12 L 124.57 60.87 L 119.51 58.09 L 113.8 55.82 L 107.56 54.14 L 100.92 53.07 L 94.02 52.65 L 87 52.87 L 80 53.74 L 73.16 55.24 L 66.6 57.33 L 60.45 59.97 L 54.82 63.09 L 49.8 66.64 L 45.47 70.52 L 41.89 74.68 L 39.1 79.01 L 37.13 83.43 L 35.99 87.87 L 35.67 92.22 L 36.14 96.42 L 37.36 100.39 L 39.27 104.07"/><path d="M 141.2 80 L 140.64 75.73 L 138.97 71.58 L 136.23 67.65 L 132.49 64.04 L 127.82 60.85 L 122.34 58.16 L 116.17 56.04 L 109.44 54.56 L 102.3 53.74 L 94.91 53.61 L 87.43 54.18 L 80 55.43 L 72.78 57.34 L 65.92 59.86 L 59.53 62.93 L 53.74 66.49 L 48.63 70.46 L 44.29 74.75 L 40.78 79.26 L 38.13 83.9 L 36.35 88.57 L 35.45 93.19 L 35.39 97.66 L 36.14 101.9 L 37.64 105.83 L 39.82 109.39"/><path d="M 106.52 80 L 109 80 L 111.47 80 L 113.95 80 L 116.43 80 L 118.91 80 L 121.38 80 L 123.86 80 L 126.34 80 L 128.81 80 L 131.29 80 L 133.77 80 L 136.25 80 L 138.72 80 L 141.2 80"/><path d="M 103.93 65.8 L 106.06 65.75 L 108.19 65.7 L 110.32 65.65 L 112.45 65.6 L 114.58 65.55 L 116.71 65.5 L 118.84 65.45 L 120.97 65.4 L 123.1 65.35 L 125.23 65.3 L 127.35 65.26 L 129.48 65.21 L 131.61 65.16 L 133.74 65.11"/><path d="M 96.19 53.08 L 97.44 53.25 L 98.69 53.41 L 99.93 53.58 L 101.18 53.74 L 102.42 53.91 L 103.67 54.07 L 104.92 54.24 L 106.16 54.4 L 107.41 54.57 L 108.65 54.73 L 109.9 54.9 L 111.15 55.06 L 112.39 55.23 L 113.64 55.39"/><path d="M 83.72 43.6 L 83.95 44.36 L 84.17 45.12 L 84.39 45.88 L 84.62 46.64 L 84.84 47.4 L 85.06 48.16 L 85.29 48.92 L 85.51 49.68 L 85.73 50.45 L 85.96 51.21 L 86.18 51.97 L 86.4 52.73 L 86.63 53.49 L 86.85 54.25"/><path d="M 67.94 39.28 L 67.44 40.92 L 66.94 42.55 L 66.44 44.19 L 65.94 45.82 L 65.45 47.46 L 64.95 49.1 L 64.45 50.73 L 63.95 52.37 L 63.45 54 L 62.95 55.64 L 62.45 57.27 L 61.95 58.91 L 61.45 60.54 L 60.95 62.18"/><path d="M 51.77 41.68 L 51.12 44.19 L 50.46 46.7 L 49.8 49.21 L 49.14 51.71 L 48.49 54.22 L 47.83 56.73 L 47.17 59.24 L 46.51 61.75 L 45.86 64.26 L 45.2 66.77 L 44.54 69.28 L 43.88 71.79 L 43.23 74.3 L 42.57 76.8"/><path d="M 39.44 51.13 L 39.15 54.18 L 38.86 57.24 L 38.57 60.29 L 38.28 63.35 L 37.99 66.4 L 37.7 69.45 L 37.41 72.51 L 37.12 75.56 L 36.83 78.62 L 36.54 81.67 L 36.25 84.73 L 35.96 87.78 L 35.68 90.83 L 35.39 93.89"/></g><path d="M 106.52 80 L 109 80 L 111.47 80 L 113.95 80 L 116.43 80 L 118.91 80 L 121.38 80 L 123.86 80 L 126.34 80 L 128.81 80 L 131.29 80 L 133.77 80 L 136.25 80 L 138.72 80 L 141.2 80" stroke-width="0.76px" opacity="0.58"/><path vector-effect="non-scaling-stroke" d="M 136.34 80 L 135.84 75.78 L 134.32 71.67 L 131.83 67.75 L 128.43 64.12 L 124.18 60.87 L 119.17 58.08 L 113.52 55.8 L 107.34 54.09 L 100.76 52.99 L 93.92 52.53 L 86.95 52.72 L 80 53.54 L 73.2 54.99 L 66.68 57.03 L 60.56 59.61 L 54.95 62.68 L 49.94 66.18 L 45.61 70.02 L 42.02 74.13 L 39.22 78.42 L 37.23 82.82 L 36.06 87.23 L 35.71 91.57 L 36.14 95.77 L 37.32 99.74 L 39.21 103.43 L 41.73 106.78 L 44.81 109.73 L 48.39 112.24 L 52.36 114.29 L 56.66 115.85 L 61.19 116.9 L 65.87 117.46 L 70.62 117.5 L 75.35 117.06 L 80 116.15 L 84.5 114.79 L 88.79 113.01 L 92.81 110.83 L 96.52 108.31 L 99.88 105.47 L 102.86 102.35 L 105.42 98.99 L 107.54 95.43 L 109.21 91.71 L 110.41 87.87 L 111.13 83.96 L 111.38 80 L 111.38 80 L 111.13 76.04 L 110.41 72.13 L 109.21 68.29 L 107.54 64.57 L 105.42 61.01 L 102.86 57.65 L 99.88 54.53 L 96.52 51.69 L 92.81 49.17 L 88.79 46.99 L 84.5 45.21 L 80 43.85 L 75.35 42.94 L 70.62 42.5 L 65.87 42.54 L 61.19 43.1 L 56.66 44.15 L 52.36 45.71 L 48.39 47.76 L 44.81 50.27 L 41.73 53.22 L 39.21 56.57 L 37.32 60.26 L 36.14 64.23 L 35.71 68.43 L 36.06 72.77 L 37.23 77.18 L 39.22 81.58 L 42.02 85.87 L 45.61 89.98 L 49.94 93.82 L 54.95 97.32 L 60.56 100.39 L 66.68 102.97 L 73.2 105.01 L 80 106.46 L 86.95 107.28 L 93.92 107.47 L 100.76 107.01 L 107.34 105.91 L 113.52 104.2 L 119.17 101.92 L 124.18 99.13 L 128.43 95.88 L 131.83 92.25 L 134.32 88.33 L 135.84 84.22 L 136.34 80 Z" stroke-width="0.54px" stroke-dasharray="4.2px, 3.8px" opacity="0.38"/><path vector-effect="non-scaling-stroke" d="M 141.2 80 L 140.64 75.73 L 138.97 71.58 L 136.23 67.65 L 132.49 64.04 L 127.82 60.85 L 122.34 58.16 L 116.17 56.04 L 109.44 54.56 L 102.3 53.74 L 94.91 53.61 L 87.43 54.18 L 80 55.43 L 72.78 57.34 L 65.92 59.86 L 59.53 62.93 L 53.74 66.49 L 48.63 70.46 L 44.29 74.75 L 40.78 79.26 L 38.13 83.9 L 36.35 88.57 L 35.45 93.19 L 35.39 97.66 L 36.14 101.9 L 37.64 105.83 L 39.82 109.39 L 42.6 112.53 L 45.9 115.2 L 49.63 117.37 L 53.68 119.02 L 57.97 120.13 L 62.4 120.71 L 66.9 120.77 L 71.38 120.33 L 75.77 119.41 L 80 118.04 L 84.02 116.25 L 87.79 114.08 L 91.27 111.58 L 94.42 108.78 L 97.23 105.71 L 99.69 102.43 L 101.77 98.96 L 103.48 95.34 L 104.81 91.61 L 105.76 87.78 L 106.33 83.91 L 106.52 80 L 106.52 80 L 106.33 76.09 L 105.76 72.22 L 104.81 68.39 L 103.48 64.66 L 101.77 61.04 L 99.69 57.57 L 97.23 54.29 L 94.42 51.22 L 91.27 48.42 L 87.79 45.92 L 84.02 43.75 L 80 41.96 L 75.77 40.59 L 71.38 39.67 L 66.9 39.23 L 62.41 39.29 L 57.97 39.87 L 53.68 40.98 L 49.63 42.63 L 45.9 44.8 L 42.6 47.47 L 39.82 50.61 L 37.64 54.17 L 36.14 58.1 L 35.39 62.34 L 35.45 66.81 L 36.35 71.43 L 38.13 76.1 L 40.78 80.74 L 44.29 85.25 L 48.63 89.54 L 53.73 93.51 L 59.53 97.07 L 65.92 100.14 L 72.78 102.66 L 80 104.57 L 87.43 105.82 L 94.91 106.39 L 102.3 106.26 L 109.44 105.44 L 116.17 103.96 L 122.34 101.84 L 127.82 99.15 L 132.49 95.96 L 136.23 92.35 L 138.97 88.42 L 140.64 84.27 L 141.2 80 Z" stroke-width="1.3px" opacity="0.82"/></g></svg>
  </label>`;
const lens = select("Lens", [["hephaestus", "Hephaestus"], ["ares", "Ares⁻¹"]], root.dataset.context, v => {
  root.dataset.context = v;
  preference("lens", v);
});
lens.title = "Hephaestus for Workflow builders or Ares⁻¹ for CERT assessors. This changes presentation only.";
const theme = select("Appearance", [["dark", "Dark"], ["light", "Light"], ["system", "System"]], root.dataset.appearance, v => {
  setTheme(v);
  preference("theme", v);
});
brand.querySelector(".lens").append(lens);
const appearance = el("label", null, "appearance");
appearance.append(icon("Appearance"), theme);
brand.append(appearance);
document.title = "Review Studio";
$("save").textContent = "Save";
for (const id of ["undo", "redo", "save"]) $(id).prepend(icon($(id).textContent));
$("undo").onclick = () => act({ type: "undo" });
$("redo").onclick = () => act({ type: "redo" });
const settingsButton = button("Agent settings", () => openMode("settings")),
  keysButton = button("Keys", () => openMode("keys"));
$("history-tools").prepend(keysButton, settingsButton);
const waitLine = el("div", null, "agent-working");
const waitText = el("span");
waitText.setAttribute("role", "status");
const cancelRequest = button("Cancel request", async () => {
  cancelRequest.disabled = true;
  waitText.textContent = "Canceling request…";
  try {
    await post({ type: "cancel_agent" });
  } catch (e) {
    cancelRequest.disabled = false;
    waitText.textContent = e.message;
  }
});
waitLine.append(waitText, cancelRequest);
waitLine.hidden = true;
document.querySelector(".feedback-line").prepend(waitLine);
function setWaiting(selection, scope) {
  waiting = !!selection;
  waitLine.hidden = !waiting;
  cancelRequest.disabled = !waiting;
  waitText.textContent = waiting ? `Waiting for ${selection.model} on ${scope} (up to 90 s)` : "";
  waitText.title = waitText.textContent;
  for (const control of main.querySelectorAll("[data-ask]")) control.disabled = waiting;
}
const dialog = $("editor");
function save() {
  if (waiting || ui.argumentDraft) {
    status(waiting ? "Wait for the answer or cancel the request before saving." :
      "Return to Argument. Apply or dismiss the pending changes before saving.");
    return;
  }
  if (!drafts.size) return act({ type: "save" });
  const key = detail.querySelector("form")?.dataset.draftKey;
  const entry = drafts.get(key) || drafts.values().next().value;
  const where = entry.where;
  $("editor-title").textContent = `Unsent ${entry.ui.mode === "ask" ? "request" : entry.ui.mode} on ${where}`;
  $("editor-description").textContent =
    `“${[entry.value, entry.to].filter(Boolean).join(" · ")}” (${[...drafts.values()].indexOf(entry) + 1} of ${drafts.size})`;
  const discard = button("Discard and save", () => {
    dialog.close();
    const key = [...drafts].find(([, v]) => v === entry)[0];
    drafts.delete(key);
    if (detail.querySelector("form")?.dataset.draftKey === key) openMode(null);
    save();
  });
  $("editor-form").replaceChildren(
    $("editor-title"),
    $("editor-description"),
    button(
      entry.ui.mode === "ask" ? "Review request" : "Add and save",
      async () => {
        dialog.close();
        if (ui.doc !== entry.ui.doc && !await switchFile(entry.ui.doc)) return;
        Object.assign(ui, entry.ui);
        if (ui.remark && !visible().some((r) => r.id === ui.remark))
          ui.filter = "all";
        showTab("inspector");
        render();
        const f = detail.querySelector("form");
        if (!f || drafts.get(f.dataset.draftKey) !== entry) {
          status(
            "The selection for this text changed. Your unsent text is still available below.",
          );
          const copy = el("textarea");
          copy.value = entry.value;
          copy.readOnly = true;
          detail.append(field("Unsent text", copy));
          return;
        }
        if (entry.ui.mode === "ask") {
          f.querySelector("textarea").focus();
          return;
        }
        if (f.reportValidity()) {
          saveAfter = true;
          f.requestSubmit();
        }
      },
      "primary",
    ),
    button("Keep unsent and save", () => { dialog.close(); act({ type: "save" }); }),
    discard,
    button("Cancel", () => dialog.close()),
  );
  if (!dialog.open) dialog.showModal();
}
$("save").onclick = save;
window.addEventListener("beforeunload", (e) => {
  if (drafts.size || view?.dirty || ui.argumentDraft || waiting) {
    e.preventDefault();
    e.returnValue = "";
  }
});
$("reload").onclick = load;
function status(text, tone = "") {
  feedback.textContent = text;
  feedback.title = text;
  feedback.dataset.tone = tone;
}
async function request(url, options) {
  const response = await (globalThis.reviewStudioTransport ?? fetch)(url, options);
  const body = await response.json();
  if (!response.ok) {
    if (body.code === "review_revision") $("reload").hidden = false;
    throw Object.assign(Error(body.error || response.statusText), {
      code: body.code,
    });
  }
  return body;
}
let diagramAssets;
function loadDiagramAssets() {
  if (diagramAssets) return diagramAssets;
  const css = el("link"), script = el("script");
  css.rel = "stylesheet";
  css.href = "/diagram.css";
  script.src = "/diagram.js";
  script.defer = true;
  const assets = [];
  if (!document.head.querySelector('link[href="/diagram.css"]')) assets.push(css);
  if (!window.RegenDiagram && !document.head.querySelector('script[src="/diagram.js"]')) assets.push(script);
  diagramAssets = Promise.all(assets.map(asset => new Promise((resolve, reject) => {
    asset.onload = resolve;
    asset.onerror = () => reject(Error("Diagram controls could not load. Reload the studio."));
    document.head.append(asset);
  })));
  return diagramAssets;
}
if (!replaying) loadDiagramAssets().catch(() => { /* Display failures in the drawer. */ });

const drawer = el("aside", null, "diagram-drawer");
drawer.setAttribute("aria-labelledby", "diagram-heading");
drawer.hidden = true;
document.body.append(drawer);
let diagramReturn, diagramRequest = 0;
function closeDiagram(restore = true) {
  diagramRequest++;
  const book = drawer.querySelector("[data-rgd]");
  if (book) window.RegenDiagram?.unmount(book);
  drawer.replaceChildren();
  drawer.hidden = true;
  if (restore) (diagramReturn?.isConnected ? diagramReturn : paper.firstChild).focus({preventScroll:true});
}
async function showDiagram(answer, rendered) {
  const prior = document.activeElement;
  closeDiagram(false);
  const ticket = diagramRequest, revision = view.revision;
  diagramReturn = prior;
  const title = el("h2", answer ? "Agent diagram" : "Review context");
  title.id = "diagram-heading";
  const bar = el("div", null, "diagram-heading");
  const close = button("Close diagram", () => closeDiagram());
  bar.append(title, close);
  const area = el("div", "Drawing diagram…", "diagram-view");
  area.setAttribute("aria-busy", "true");
  drawer.append(bar, el("p", answer ? answer.text : ui.doc), area);
  if (!answer) appendNeighbors(drawer, doc());
  drawer.hidden = false;
  close.focus({preventScroll:true});
  try {
    const payload = answer ? {book:answer.turn.book} :
      {document:ui.doc, target:ui.target, unit:current()?.unit || null};
    const [result] = await Promise.all([rendered ? {diagram:rendered} :
      post({type:"render_diagram", ...payload}), loadDiagramAssets()]);
    if (ticket !== diagramRequest) return;
    if (revision !== view.revision) return closeDiagram();
    // Only the fragment returned by the native renderer. Imported turns supply JSON only.
    area.innerHTML = result.diagram;
    const book = area.querySelector("[data-rgd]");
    if (book && window.RegenDiagram) window.RegenDiagram.mount(book);
    else if (!area.querySelector(".rgd-static")) throw Error("Diagram unavailable. Reload the studio and try again.");
  } catch (e) {
    area.replaceChildren(el("p", e.message, "agent-error"));
  } finally {
    area.removeAttribute("aria-busy");
  }
}

async function loadArgument() {
  const active = view.documents.find(d => d.path === (ui.doc || view.active_document));
  if (active?.argument) view.argument = {...active.argument, reading:true};
  else if (view.argument?.reading) delete view.argument;
  if (view.argument && typeof drawArgument !== "function") {
    await new Promise((resolve, reject) => {
      const script = el("script");
      script.src = "/argument.js";
      script.onload = resolve;
      script.onerror = () => reject(Error("Argument controls unavailable. Reload the studio."));
      document.head.append(script);
    });
  }
}
async function load() {
  try {
    const token = new URLSearchParams(location.hash.slice(1)).get("t");
    if (token) {
      window.history.replaceState(null, "", location.pathname);
      try {
        await request("/session", {method:"POST", headers:{"Content-Type":"application/json"}, body:JSON.stringify(token)});
      } catch (e) {
        if (e.code !== "launch_refused") throw e;
      }
    }
    view = await request(ui.doc ? "/api/state?doc=" + encodeURIComponent(ui.doc) : "/api/state");
    await loadArgument();
    if (view.outside.length) {
      outside = {document:view.outside[0], opened:true};
      writeRegion = detail;
      ui.justSaved = true;
      showTab("inspector");
    }
    ui.doc = view.active_document ?? view.documents[0]?.path;
    render(!!ui.mode);
    $("reload").hidden = true;
    status(`Working as ${view.actor.user}`);
  } catch (e) {
    status(e.message);
    if (e.code === "session_required" && !view) {
      const message = el("p", e.message, "frame");
      message.setAttribute("role", "alert");
      document.body.replaceChildren(message);
    }
  }
}
const post = (payload) =>
  request("/api/action", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ ...payload, revision: view.revision, active_document: ui.doc }),
  });
async function act(payload) {
  const ask = payload.type === "ask",
    preserve = ["save", "undo", "redo"].includes(payload.type),
    follow = saveAfter;
  saveAfter = false;
  const submitted = formSubmission;
  formSubmission = null;
  if (busy || (ask && waiting)) return false;
  const sent = drafts.get(submitted);
  const sourceForm = detail.querySelector("form"),
    sourceMode = ui.mode;
  if (ask) {
    setWaiting(payload.selection, payload.target === "document" ? "the whole document" : payload.target);
    sourceForm.setAttribute("aria-busy", "true");
    sourceForm.inert = true;
    sourceForm.querySelector(".cancel-form").disabled = true;
    sourceForm.querySelector(".agent-error").textContent = "";
  } else {
    busy = true;
    main.setAttribute("aria-busy", "true");
    $("history-tools").inert = true;
  }
  try {
    const next = await post(payload);
    if (ask) setWaiting(null);
    ui.justSaved = ["save", "write_file"].includes(payload.type);
    if (next.revision >= view.revision) view = next;
    await loadArgument();
    if (!doc()) {
      ui.doc = view.active_document;
      ui.target = "document";
      ui.remark = ui.mode = ui.batch = ui.reverting = null;
    }
    const finished =
      ui.mode === sourceMode &&
      sourceForm === detail.querySelector("form") &&
      drafts.get(submitted) === sent;
    if (submitted && drafts.get(submitted) === sent) drafts.delete(submitted);
    const keep = ui.mode && (preserve || !finished || (ask && !submitted));
    if (!keep && !preserve) {
      if (!follow) ui.mode = ui.reverting = null;
      ui.batch = null;
    }
    if (follow && finished && submitted) showDetail();
    if (["write_file", "use_outside"].includes(payload.type)) outside = null;
    render(keep || (follow && ui.mode));
    if (!ui.mode && ["decide", "revert", "write_file"].includes(payload.type))
      inspector.scrollTop = 0;
    const answer = ask ? view.remarks.find(n => n.id === next.answer && n.turn) : null;
    if (answer && finished && !ui.mode && !ui.shaping && ui.tab === "inspector")
      focusAnswer(answer.id);
    if (answer?.turn.task === "diagram" && finished && next.diagram && !ui.mode)
      showDiagram(answer, next.diagram);
    const result = next.save_result;
    status(
      result
        ? `Saved revision ${result.revision}`
        : answer ? (finished ? `Agent ${answer.kind} recorded.` : `Agent ${answer.kind} recorded. Open History to revisit the source.`)
        : payload.type === "settings" ? "Agent settings saved for this session."
        : view.history[0],
    );
    if (result) {
      feedback.title = result.path;
      if (!ui.mode) inspector.scrollTop = 0;
    }
    return true;
  } catch (e) {
    status(e.code === "file_changed" ? "File not written" : e.message, "error");
    const issue = sourceForm?.querySelector(":scope > .agent-error");
    if (issue?.isConnected && (ask || payload.type === "settings")) {
      issue.textContent = e.message;
      issue.scrollIntoView({block:"nearest"});
    }
    if (e.code === "file_changed") {
      ui.justSaved = true;
      outside = { document: payload.document || ui.doc, message: e.message };
      if (view.argument) writeRegion = detail;
      if (writeRegion === detail) showTab("inspector");
      render();
    }
    return false;
  } finally {
    if (ask) {
      sourceForm.removeAttribute("aria-busy");
      sourceForm.inert = false;
      sourceForm.querySelector(".cancel-form").disabled = false;
      if (waiting) setWaiting(null);
    } else {
      busy = false;
      main.removeAttribute("aria-busy");
      $("history-tools").inert = false;
    }
    if (follow && (!submitted || !drafts.has(submitted))) save();
  }
}
const doc = () => view.documents.find((d) => d.path === ui.doc);
async function switchFile(path, target = "document", remark = null) {
  if (busy) return false;
  if (waiting && path !== ui.doc) {
    status("Wait for the answer or cancel the request before switching files.");
    return false;
  }
  const file = view.documents.find(d => d.path === path);
  if (!file) return false;
  busy = true;
  try {
    if (!file.blocks) {
      status(`Opening ${path}`);
      const row = await request("/api/document?path=" + encodeURIComponent(path));
      if (row.revision !== view.revision || row.sha256 !== file.sha256) {
        $("reload").hidden = false;
        throw Error("The review changed. Reload before switching files.");
      }
      const previous = doc();
      if (previous && view.documents.length > 8) {
        delete previous.blocks;
        delete previous.hunks;
        delete previous.preview;
        delete previous.argument;
      }
      Object.assign(file, row);
    }
    if (path !== ui.doc) {
      ui.shaping = undefined;
      ui.visual = false;
      if (typeof drawArgument === "function") caseSelected = undefined;
    }
    ui.doc = path;
    await loadArgument();
    ui.filter = "all";
    ui.batch = null;
    paper.scrollTop = 0;
    pick(target, remark);
    return true;
  } catch (e) {
    status(e.message);
    return false;
  } finally {
    busy = false;
  }
}
function drawFiles() {
  const query = search.value.toLowerCase();
  for (const chip of chips.children)
    chip.setAttribute("aria-pressed", String(fileFilter === chip.textContent));
  matching = view.documents.filter(d => d.path.toLowerCase().includes(query) && (
    fileFilter === "All" ||
    (fileFilter === "Changed" && d.status !== "unchanged") ||
    (fileFilter === "Remarks" && d.remark_count) ||
    (fileFilter === "Unjudged" && d.unjudged_count)
  ));
  const groups = new Map();
  for (const file of matching) {
    if (!groups.has(file.group)) groups.set(file.group, []);
    groups.get(file.group).push(file);
  }
  tree.replaceChildren();
  if (!matching.length) tree.append(el("p", "No files match. Clear the search or choose All."));
  for (const [name, files] of groups) {
    const group = el("details");
    group.append(el("summary", `${name} (${files.length})`));
    const fill = () => {
      if (!group.open || group.childElementCount > 1) return;
      const rows = document.createDocumentFragment();
      for (const d of files) {
        const path = name === "Root" ? d.path : d.path.slice(name.length + 1);
        const row = button(null, () => switchFile(d.path), "file-row");
        row.title = d.path;
        row.dataset.path = d.path;
        row.append(el("span", path), el("small", d.kind), el("small", d.status, d.status));
        if (d.path === ui.doc) row.setAttribute("aria-current", "page");
        rows.append(row);
      }
      group.append(rows);
    };
    group.open = query.length > 0 || expanded.has(name);
    group.ontoggle = () => {
      if (!group.isConnected) return;
      if (!search.value) {
        if (group.open) expanded.add(name);
        else expanded.delete(name);
      }
      fill();
    };
    tree.append(group);
    fill();
  }
}
function navigate(d) {
  if (view.documents.length < 2) return;
  navigatorPane.hidden = false;
  if (treeView !== view.documents) {
    const remarks = view.remarks.filter(r => !r.turn && !r.endorsement);
    const closed = remarks.filter(r => r.closed).length;
    totals.textContent = `${view.required - view.unjudged} / ${view.required} judged. ${remarks.length - closed} remarks open, ${closed} closed.`;
    expanded.add(d.group);
    treeView = view.documents;
    drawFiles();
  }
  if (treePath !== d.path) {
    treePath = d.path;
    tree.querySelector("[aria-current]")?.removeAttribute("aria-current");
    if (!expanded.has(d.group)) {
      expanded.add(d.group);
      drawFiles();
    }
    const row = tree.querySelector(`[data-path="${CSS.escape(d.path)}"]`);
    row?.setAttribute("aria-current", "page");
    row?.scrollIntoView({block:"nearest"});
  }
}
function stepFile(n) {
  if (!matching.length) return;
  const i = matching.findIndex(d => d.path === ui.doc);
  const next = i < 0 ? (n > 0 ? 0 : matching.length - 1) : (i + n + matching.length) % matching.length;
  switchFile(matching[next].path);
}
const notes = () =>
  view.remarks.filter(
    (r) => r.document === ui.doc && !r.turn && !r.endorsement,
  );
const visible = () =>
  notes().filter(
    (r) =>
      ui.filter === "all" ||
      (ui.filter === "unplaced" && !r.target) ||
      (ui.filter === "pending" && !r.action) ||
      ui.filter === "o:" + r.origin ||
      ui.filter === "s:" + r.section,
  );
function actor(r) {
  const o = view.origins.find((v) => v.id === r.origin);
  return view.actors.find((v) => v.id === o?.actor)?.user || "Reviewer";
}
function chip(label, kind) {
  const b = el("b", label, "chip");
  b.dataset.tone = ({
    blocking:"error", advisory:"warning", major:"warning", minor:"info", question:"info", claimed:"warning",
    accept:"success", reject:"error", defer:"warning", resolve:"success", apply:"success",
  })[kind] || "neutral";
  return b;
}
function routeBadge(id, unit, remark) {
  const origin = view.origins.find(o => o.id === id);
  if (!origin?.agent && !view.actors.some(a => a.id === origin?.actor && a.kind === "agent")) return;
  const witness = view.route_witnesses?.find(w => {
    const active = unit || view.units.find(u => u.id === w.unit);
    return w.origin === id && active?.id === w.unit && w.item === active.item &&
      w.revision.sha256 === active.revision.sha256 && (!remark || w.remarks.includes(remark));
  });
  if (!witness) return chip("Informational · no route witness", "question");
  const kind = witness.cross_family ? "Cross-family witness" : "Route witness";
  const badge = chip(kind + " · published revision " + witness.published, "accept");
  badge.title = [witness.provider, witness.model, "Run " + witness.run, "Receipt " + witness.receipt].join("\n");
  return badge;
}
function appendNeighbors(region, file) {
  if (!file?.neighbors?.length) return;
  const group = el("details", null, "neighbors");
  group.append(el("summary", "Repository context (" + file.neighbors.length + ")"));
  const list = el("dl");
  for (const [kind, value] of file.neighbors) {
    const key = cap(kind.replaceAll("_", " "));
    const title = el("dt"), entry = el("dd");
    title.append(kind === "stale_note" ? chip(key, "advisory") : key);
    if (view.documents.some(d => d.path === value) && !kind.endsWith("_note")) {
      entry.append(button(value, () => switchFile(value)));
    } else entry.textContent = value;
    list.append(title, entry);
  }
  group.append(list);
  group.open = file.neighbors.some(([kind]) => kind === "stale_note");
  region.append(group);
}
function actionName(a) {
  return typeof a === "string" ? a : Object.keys(a || {})[0] || "undecided";
}
const cap = (s) => (s ? s[0].toUpperCase() + s.slice(1) : "");
const state = (r) => r.claimed_via ? "Claimed · not counted" :
  r.action?.resolve && !r.closed ? "Resolved · still open" :
  ({
    accept: "Accepted",
    apply: "Applied",
    reject: "Rejected",
    defer: "Deferred",
    resolve: "Resolved",
    undecided: "Undecided",
  })[actionName(r.action)];
const answers = (r) =>
  view.remarks.filter(
    (n) =>
      n.turn &&
      (r
        ? n.turn.remark === r.id
        : !n.turn.remark && n.document === ui.doc && n.target === ui.target),
  );
function decisionText(r) {
  if (r.claimed_via) return `Claimed by ${r.decided_by} through ${r.claimed_via}; not counted`;
  if (r.endorsement && !r.action) return "Open finding";
  if (r.action?.resolve && !r.closed) {
    const support = r.action.resolve.support;
    const why = support.disposition ? "the supporting decision does not close this issue" : "the cited edit does not close this issue";
    return `Resolved by ${r.decided_by} · still open: ${why}.`;
  }
  const d = r.action?.reject || r.action?.defer || r.action?.resolve;
  return (
    state(r) +
    (r.decided_by ? " by " + r.decided_by : "") +
    (d?.to ? " to " + d.to : "") +
    (d?.reason ? `: “${d.reason}”` : "")
  );
}
function openMode(m, reverting = null) {
  if (main.classList.contains("shaping")) toggleArgument(false);
  ui.justSaved = false;
  ui.mode = m;
  ui.reverting = reverting;
  showTab("inspector");
  showDetail();
  inspector.scrollTop = 0;
  const first = m === "ask" ? inspector.firstChild :
    detail.querySelector("textarea,input,select") ||
    [...detail.querySelectorAll("button")].find(b => b.checkVisibility ? b.checkVisibility() : b.offsetParent !== null) ||
    detail.querySelector("button:not(.phone-nav button)");
  inspector.firstChild.tabIndex = -1;
  first?.focus({preventScroll:true});
}
function relative(n) {
  const rows = visible();
  if (rows.length)
    selectNote(
      rows[
        (Math.max(
          -1,
          rows.findIndex((r) => r.id === ui.remark),
        ) +
          n +
          rows.length) %
          rows.length
      ],
    );
}
function current() {
  return visible().find((r) => r.id === ui.remark) ||
    view.remarks.find((r) => r.endorsement && r.document === ui.doc && r.id === ui.remark);
}
function targetText() {
  const d = doc();
  if (ui.target === "document") return d.kind === "code" && ui.mode === "edit" ? d.blocks.map(b => b.text).join("") : d.path;
  const span = codeSpan(d, ui.target);
  if (span) {
    const [start, end] = span;
    const decoder = new TextDecoder("utf-8", {ignoreBOM:true});
    return d.blocks.filter(b => b.start < end && b.end > start).map(b =>
      decoder.decode(new TextEncoder().encode(b.text).subarray(Math.max(0, start - b.start), end - b.start))
    ).join("");
  }
  for (const b of d.blocks) {
    if (b.id === ui.target) return b.text;
    const e = b.elements.find((v) => v.id === ui.target);
    if (e) return e.text;
  }
  return "";
}
function codeSpan(d, target) {
  const m = d.kind === "code" && /^s(\d+)-(\d+)$/.exec(target);
  return m && +m[1] <= +m[2] && +m[2] <= d.bytes ? [+m[1], +m[2]] : null;
}
function sourceBlock(node, block, bind) {
  node.classList.add("source-block");
  let offset = block.start, line = block.line;
  const encoder = new TextEncoder();
  // Split ReGen's token stream across lines. Never normalize CRLF, NUL or a BOM.
  const chunks = [];
  if (block.syntax) {
    const code = el("code");
    code.innerHTML = block.syntax.replaceAll("\r", "&#13;");
    if (code.textContent === block.text) {
      for (const child of code.childNodes) {
        for (const part of child.textContent.match(/[^\n]*\n|[^\n]+$/g) || []) {
          chunks.push(child.nodeType === 1 ? el("span", part, child.className) : document.createTextNode(part));
        }
      }
    }
  }
  let token = 0;
  for (const text of block.text.match(/[^\n]*\n|[^\n]+$/g) || []) {
    const row = el("span", null, "source-line");
    if (chunks.length) {
      do { row.append(chunks[token++]); }
      while (token < chunks.length && !row.lastChild.textContent.endsWith("\n"));
    } else row.textContent = text;
    row.dataset.line = line++;
    row.dataset.offset = offset;
    const end = offset + encoder.encode(text).length;
    bind(row, `s${offset}-${end}`);
    node.append(row);
    offset = end;
  }
}
function selectedCode() {
  const selection = window.getSelection();
  if (!selection.rangeCount || selection.isCollapsed) return null;
  const range = selection.getRangeAt(0);
  const offset = (node, i) => {
    const line = (node.nodeType === 1 ? node : node.parentElement)?.closest(".source-line");
    if (!line || !draft.contains(line)) return null;
    const prefix = document.createRange();
    prefix.selectNodeContents(line);
    prefix.setEnd(node, i);
    return +line.dataset.offset + new TextEncoder().encode(prefix.toString()).length;
  };
  const start = offset(range.startContainer, range.startOffset);
  const end = offset(range.endContainer, range.endOffset);
  return start != null && end > start ? `s${start}-${end}` : null;
}
function pick(target, id, scroll = true) {
  ui.justSaved = false;
  status("");
  ui.mode = ui.reverting = null;
  ui.target = target;
  if (target !== "document" || id) ui.visual = false;
  ui.remark = id;
  inspector.scrollTop = 0;
  render();
  if (scroll) {
    draft
      .querySelector('[aria-current="location"]')
      ?.scrollIntoView({ block: "nearest" });
    list
      .querySelector('[aria-current="true"]')
      ?.scrollIntoView({ block: "nearest" });
  }
}
function selectNote(r) {
  showTab("inspector");
  pick(r.whole_document ? "document" : r.target, r.id);
}
function render(keepEditor = false) {
  if (!drawer.hidden) closeDiagram(false);
  main.hidden = false;
  const d = doc();
  if (!d) {
    status("No draft subjects");
    return;
  }
  navigate(d);
  const selectedRemark = current();
  if (!keepEditor && !selectedRemark) ui.remark = null;
  if (selectedRemark) ui.target = selectedRemark.whole_document ? "document" : selectedRemark.target;
  if (
    ui.target &&
    ui.target !== "document" && !codeSpan(d, ui.target) &&
    !d.blocks.some(
      (b) => b.id === ui.target || b.elements.some((e) => e.id === ui.target),
    )
  )
    ui.target = "document";
  for (const [i, id] of ["undo", "redo"].entries()) {
    const b = $(id);
    b.disabled = !view[id];
    b.hidden = false;
    b.title = `${cap(id)}: ${view.steps[i] || "no change"}`;
  }
  $("save").disabled = false;
  settingsButton.hidden = !view.settings;
  $("actor-label").textContent = !view.saved
    ? view.dirty
      ? "Not saved yet · Changes pending"
      : "Not saved yet"
    : view.dirty
      ? `Unsaved changes since revision ${view.saved}`
      : "All changes saved";
  const pending = notes().filter((r) => !r.action);
  const open = view.remarks.filter(
    (r) => r.severity === "blocking" && !r.closed,
  );
  const accepted = open.filter((r) => r.action === "accept").length;
  const own = open.filter((r) => r.endorsement).map((r) => `${actor(r) === view.actor.user ? "your" : actor(r) + "’s"} finding on ${r.document}`);
  const count = `${open.length} blocking still open${accepted ? ` (${accepted} accepted, not resolved)` : ""}${own.length ? ": includes " + own.join("; ") : ""}`;
  const saved = $("actor-label").textContent;
  const stale = view.stale_judged ? `${view.stale_judged} item${view.stale_judged === 1 ? "" : "s"} to judge again` : "";
  $("actor-label").textContent = stale
    ? `${view.dirty ? "Unsaved" : saved} · ${stale} · ${open.length} blocking still open`
    : `${saved} · ${open.length} blocking still open`;
  $("actor-label").title = [saved, stale, count].filter(Boolean).join(" · ");
  progress.textContent = `${pending.length} undecided · ${count}`;
  tabs.firstChild.textContent = view.documents.length > 1 ? "Files & remarks" : `Remarks (${visible().length} of ${notes().length})`;
  units.replaceChildren(
    el(
      "summary",
      `Finish review · ${view.units.length - view.unjudged} of ${view.units.length} required items judged`,
    ),
  );
  units.querySelector("summary").prepend(icon("Judge"));
  for (const u of view.units) {
    if (view.documents.length > 1 && u.document !== ui.doc) continue;
    const box = el("div", null, "unit"),
      span = u.span.span;
    const verdict = u.verdicts
      .map(
        (j) =>
          `${j.verdict === "clean" ? "no findings" : `has findings, ${j.note?.startsWith("citing ") ? j.note : j.count + " cited"}`}, by ${actor(j)}`,
      )
      .join("; ");
    box.append(
      el(
        "strong",
        `${u.document}${u.criterion ? ", " + u.criterion : ""}${u.side ? ", " + u.side : ""}${view.units.length > 1 && span ? `, bytes ${span.start}–${span.end}` : ""}: ${verdict || "not judged yet"}`,
      ),
    );
    if (span && u.document === d.path && (d.kind === "code" || u.side === "baseline")) {
      if (u.side === "baseline") {
        box.append(button("Show baseline bytes", () => {
          if (ui.visual) { ui.visual = false; render(true); }
          const passage = draft.querySelector(`[data-baseline="${span.start}-${span.end}"]`);
          if (!passage) {
            status("This baseline passage is not available in the comparison.", "error");
            return;
          }
          passage.closest("details").open = true;
          passage.focus();
        }));
      } else {
        box.append(button("Inspect source bytes", () => {
          pick(`s${span.start}-${span.end}`, null);
          showTab("inspector");
          const mark = draft.querySelector("mark");
          mark?.scrollIntoView({block:"center"});
          draft.focus({preventScroll:true});
        }));
      }
    }
    for (const j of u.verdicts) {
      const badge = routeBadge(j.origin, u);
      if (badge) box.append(badge);
    }
    for (const issue of view.published_route_issues || []) {
      if (issue.unit === u.id) box.append(el("p", `Published judgment by ${actor(issue)}: ${issue.message}`));
    }
    const choices = () => {
      box.append(
        button("Reviewed: no findings", () => {
          const blockers = open.filter((r) => r.document === u.document && !(
            r.endorsement && r.unit === u.id && view.origins.some(o => o.id === r.origin && o.actor === view.actor.id)
          ));
          const relevant = view.remarks.filter(
            (r) => r.document === u.document && !r.endorsement && !r.turn,
          );
          const undecided = relevant.filter((r) => !r.action).length,
            accepted = relevant.filter((r) => r.action === "accept").length;
          if (blockers.length || undecided || accepted) {
            ui.judging = u;
            ui.blockers = blockers.length;
            ui.conflicting = `${undecided} undecided and ${accepted} accepted as findings`;
            openMode("confirm-clean");
          } else act({ type: "judge", unit: u.id, verdict: "clean" });
        }),
        button("Reviewed: has findings", () => {
          ui.judging = u;
          openMode("findings");
        }),
      );
    };
    const waiver = view.waivers.find(w => w.unit === u.id);
    if (waiver) box.append(el("p", `Waived (${waiver.class}): ${waiver.reason}`));
    else if (u.judged) {
      const change = button("Change verdict", () => {
        change.remove();
        choices();
      });
      box.append(change);
    } else {
      choices();
      if (view.can_waive) box.append(button("Waive item…", () => {
        ui.judging = u;
        openMode("waive");
      }));
    }
    units.append(box);
  }
  for (const issue of view.published_route_issues || []) {
    if (!view.units.some(u => u.id === issue.unit)) {
      units.append(el("p", `${issue.item} · Published judgment by ${actor(issue)}: ${issue.message}`));
    }
  }
  const withdrawn = el("details");
  const retired = view.remarks.filter(r => r.endorsement && r.action?.reject);
  withdrawn.append(el("summary", `Withdrawn findings (${retired.length})`));
  for (const r of view.remarks.filter((r) => r.endorsement)) {
    const who = actor(r) === view.actor.user ? "Your" : `${actor(r)}’s`;
    (retired.includes(r) ? withdrawn : units).append(button(`${who} finding on ${r.document} · ${r.closed ? decisionText(r) : "Open finding"}`, () => {
      showTab("inspector");
      switchFile(r.document, r.whole_document ? "document" : r.target, r.id);
    }));
  }
  if (retired.length) units.append(withdrawn);
  receipt(units);
  filters.replaceChildren(
    select(
      "Filter remarks",
      [
        ["all", "All remarks"],
        ["pending", "Undecided"],
        ["unplaced", "Unplaced"],
        ...[...new Set(notes().map((r) => r.origin))].map((o) => [
          "o:" + o,
          "From " + actor(notes().find((r) => r.origin === o)),
        ]),
        ...[...new Set(d.blocks.map((b) => b.section).filter(Boolean))].map(
          (s) => [
            "s:" + s,
            "Section: " +
              d.blocks
                .find((b) => b.section === s)
                .text.trim()
                .replace(/^#+\s*/, ""),
          ],
        ),
      ],
      ui.filter,
      (f) => {
        ui.filter = f;
        ui.batch = null;
        const first = visible()[0];
        pick(first ? first.target : "document", first?.id);
      },
    ),
  );
  if (visible().length)
    filters.append(
      button(ui.batch ? "Cancel selection" : "Select several", () => {
        ui.justSaved = false;
        ui.batch = ui.batch ? null : new Set();
        ui.mode = ui.reverting = null;
        render();
      }),
    );
  if (ui.batch)
    filters.append(
      button(`Select all ${visible().length}`, () => {
        ui.batch = new Set(visible().map((r) => r.id));
        render();
      }),
      button(`Review selection (${ui.batch.size})`, () => {
        inspector.scrollTop = 0;
        showTab("inspector");
        showDetail();
      }),
    );
  list.replaceChildren();
  for (const r of visible()) {
    const row = el("div", null, "queue-row");
    if (ui.batch) {
      const chk = el("input");
      chk.type = "checkbox";
      chk.checked = ui.batch.has(r.id);
      chk.setAttribute("aria-label", "Include " + r.text);
      chk.onchange = () => {
        if (chk.checked) ui.batch.add(r.id);
        else ui.batch.delete(r.id);
        render();
      };
      row.append(chk);
    }
    const b = button("", () => selectNote(r), "note");
    b.dataset.note = r.id;
    const unsent = [...drafts.values()].find((v) => v.ui.remark === r.id);
    const meta = el("small", actor(r), "note-meta");
    meta.append(chip(cap(r.severity), r.severity), chip(state(r), r.claimed_via ? "claimed" : actionName(r.action)));
    if (unsent) meta.append("Unsent " + (unsent.ui.mode === "ask" ? "request" : unsent.ui.mode));
    if (r.position?.changed_by && r.before !== r.after) meta.append("Text changed");
    b.append(meta,
      el("span", r.text),
    );
    if (r.id === ui.remark) b.setAttribute("aria-current", "true");
    row.append(b);
    list.append(row);
  }
  if (!list.children.length)
    list.append(
      el("p", "No matching remarks. Select draft text to comment.", "muted"),
    );
  const pos = paper.scrollTop;
  const previous = draft.querySelector("[data-rgd]");
  if (previous) window.RegenDiagram?.unmount(previous);
  draft.replaceChildren();
  const title = el("span", d.path);
  if (view.documents.length > 1) title.append(el("small", ` ${d.status}`, "meta"));
  if (d.hunks?.length) {
    const changes = el("details", null, "source-diff");
    changes.append(el("summary", `Changed passages (${d.hunks.length})`));
    for (const hunk of d.hunks) {
      const {start, end} = hunk.span;
      const passage = el("div", null, "passage");
      const side = hunk.added ? "Current" : "Baseline";
      if (!hunk.added) {
        passage.dataset.baseline = `${start}-${end}`;
        passage.tabIndex = -1;
      }
      passage.append(el("small", `${side} bytes [${start}, ${end})`));
      const rows = el("pre");
      const line = (text, number, change) => {
        const row = el("span", text.replace(/\r?\n$/, ""), change || "context");
        row.dataset.number = number;
        rows.append(row);
      };
      hunk.before?.forEach((v, i) => line(v, hunk.line - hunk.before.length + i));
      (hunk.text?.match(/[^\n]*\n|[^\n]+$/g) || [""]).forEach((v, i) =>
        line(v, hunk.line + i, hunk.added ? "added" : "deleted"));
      hunk.after?.forEach((v, i) => line(v, hunk.last + 1 + i));
      passage.append(rows);
      if (hunk.truncated) passage.append(el("p", "Preview truncated. Inspect the full file for the remaining changes.", "attention"));
      changes.append(passage);
    }
    draft.append(changes);
  }
  paper.firstChild.replaceChildren(
    title,
    ...(!replaying ? [button("Diagram context", () => showDiagram())] : []),
    button("Whole document", () => { ui.visual = false; pick("document", null); }),
  );
  if (d.preview) {
    for (const [label, visual] of [["Source", false], [d.preview.kind === "svg" || d.preview.kind === "diagram" ? "Visual" : "Structured", true]]) {
      const toggle = button(label, () => {
        ui.visual = visual;
        paper.scrollTop = 0;
        render(true);
        paper.querySelector(".view-toggle[aria-pressed=true]").focus({preventScroll:true});
      }, "view-toggle");
      toggle.setAttribute("aria-pressed", String(!!ui.visual === visual));
      paper.firstChild.append(toggle);
    }
  }
  function bind(node, id) {
    node.tabIndex = -1;
    node.dataset.target = id;
    if (ui.target === id && !current()?.whole_document) node.setAttribute("aria-current", "location");
    if (visible().some((r) => r.target === id)) node.classList.add("annotated");
    node.onclick = (ev) => {
      if (ev.target.closest("a")) return;
      ev.stopPropagation();
      const span = d.kind === "code" && selectedCode();
      pick(span || id, span ? null : visible().find((r) => r.target === id)?.id || null, false);
      showTab("inspector");
      draft
        .querySelector(`[data-target="${CSS.escape(id)}"]`)
        ?.focus({ preventScroll: true });
    };
    node.onkeydown = (ev) => {
      if (ev.target === node && ["Enter", " "].includes(ev.key)) {
        ev.preventDefault();
        node.click();
      }
    };
  }
  if (ui.visual && d.preview) {
    draft.replaceChildren();
    renderPreview(d);
  } else for (const b of d.blocks) {
    const node = el("div", null, "draft-block");
    if (d.kind === "code") sourceBlock(node, b, bind);
    else if (d.kind === "binary") node.append(el("pre", b.text, "asset-info"));
    else node.innerHTML = b.html; // Only ReGen's rendered block component supplies HTML.
    bind(node, d.kind === "binary" ? "document" : b.id);
    for (const sub of node.querySelectorAll("[data-studio-element]"))
      bind(sub, sub.dataset.studioElement);
    draft.append(node);
    const selected = current(),
      span = codeSpan(d, ui.target),
      pos = selected?.position ?? (span && { span: {start:span[0], end:span[1]} });
    if (
      !selected?.whole_document && pos &&
      pos.span.start < b.start + new TextEncoder().encode(b.text).length &&
      b.start < pos.span.end
    ) {
      const inside =
        node.querySelector(`[data-target="${CSS.escape(pos.target)}"]`) || node;
      inside.classList.add("in-range");
      markText(inside, b, pos);
    }
  }
  draft.tabIndex = 0;
  for (const a of draft.querySelectorAll("a")) a.tabIndex = -1;
  paper.scrollTop = pos;
  if (view.argument) drawArgument();
  else if (typeof drawArgument === "function") {
    main.classList.remove("shaping");
    document.querySelector(".skip-link").href = "#draft-heading";
    ui.argumentDraft = false;
    ui.shaping = undefined;
    casePreview = null;
  }
  if (!keepEditor) showDetail();
  events.replaceChildren(
    ...view.events.map((e) => {
      const f = e.focus;
      const r = f && view.remarks.find((r) => r.id === f.remark);
      if (!f || (!r && !f.doc)) return el("p", e.label);
      const b = button(
        e.label,
        async () => {
          const answer = f.answer && view.remarks.find(n => n.id === f.answer && n.turn);
          if (f.answer && (!answer || (!r && (answer.turn.remark || !answer.target)))) {
            status("This answer has no current location. Check the original review or undo the change.", "error");
            return;
          }
          if (await switchFile(r?.document || f.doc, r ? r.target : answer?.target || f.target, r?.id)) {
            showTab("inspector");
            if (answer) focusAnswer(answer.id);
          }
        },
        "event",
      );
      if (
        ui.filter !== "all" &&
        visible().some((n) => f.remarks?.includes(n.id) || f.remark === n.id)
      )
        b.classList.add("matched");
      if (
        (r?.id && r.id === ui.remark) ||
        (f.doc === ui.doc && f.target === ui.target)
      )
        b.setAttribute("aria-current", "true");
      return b;
    }),
  );
}
function markText(node, b, pos) {
  const bytes = new TextEncoder().encode(b.text),
    decode = new TextDecoder("utf-8", {ignoreBOM:true});
  const from = Math.max(0, pos.span.start - b.start),
    to = Math.min(bytes.length, pos.span.end - b.start);
  const startOffset = decode.decode(bytes.slice(0, from)).length,
    endOffset = decode.decode(bytes.slice(0, to)).length;
  const walker = document.createTreeWalker(node, NodeFilter.SHOW_TEXT),
    parts = [];
  while (walker.nextNode()) parts.push(walker.currentNode);
  let sourceAt = node.matches("[data-studio-element]")
    ? decode.decode(
        bytes.slice(
          0,
          b.elements.find((e) => e.id === node.dataset.target).byte_start -
            b.start,
        ),
      ).length
    : 0;
  for (const part of parts) {
    const t = part.data;
    const exact = node.classList.contains("source-block");
    if (!exact && !t.trim()) continue;
    const at = exact ? sourceAt : b.text.indexOf(t, sourceAt);
    if (at < 0) continue;
    sourceAt = at + t.length;
    let start = Math.max(0, startOffset - at),
      end = Math.min(t.length, endOffset - at);
    if (start < end) {
      const r = new Range();
      r.setStart(part, start);
      r.setEnd(part, end);
      r.surroundContents(el("mark"));
    }
  }
}
let outside = null, writeRegion = null;
function receipt(region) {
  const saved = view.receipt;
  if ((!saved && !outside) || ui.mode || (region === detail && (!ui.justSaved || outside && !outside.kept && writeRegion !== detail))) return;
  const box = el("div", null, "save-receipt");
  if (saved) {
  const name = el("details");
  name.append(
    el(
      "summary",
      `Review file ${saved.path.split(/[\\/]/).pop()}`,
    ),
    el("p", saved.path),
  );
  name.title = saved.path;
  box.append(name);
  for (const s of saved.subjects) {
    const blob = el("details");
    blob.append(
      el("summary", `${s.document}: edited version saved with the review`),
      el("p", s.blob),
    );
    box.append(blob);
    if (view.mutate && s.source && !view.dirty && outside?.document !== s.document) {
      const label = s.source.path.split(/[\\/]/).pop();
      if (view.written[s.document]?.[1] === saved.revision) {
        box.append(el("p", `${label} holds revision ${saved.revision}`));
        continue;
      }
      const write = button(`Write to ${label}`, () => {
        writeRegion = region;
        act({ type: "write_file", document: s.document });
      });
      write.title = s.source.path;
      box.append(write);
    }
  }
  if (saved.subjects.length && !outside && !saved.subjects.some(s => view.written[s.document]?.[1] === saved.revision)) {
    box.append(
      el(
        "p",
        "Saving did not change your file.",
      ),
    );
  }
  }
  if (outside && (writeRegion === region || outside.kept)) {
    const doc = outside.document;
    box.prepend(
      el("p", outside.kept ? `You’re reviewing the session text. ${doc} stays as it is. To write to it, review the outside version first.` : (outside.message || "The session still shows your saved text.")),
      ...(outside.kept ? [] : [button("Keep reviewing session text", () => {
        outside.kept = true;
        render();
      })]),
      button("Review outside version", async () => {
        try {
          const doc = outside.document,
            v = await post({ type: "outside_file", document: doc });
          box.prepend(
            el("pre", v.text),
            button("Use outside version", async () => {
              await act({
                type: "use_outside",
                document: doc,
                sha256: v.sha256,
              });
            }),
          );
        } catch (e) {
          status(e.message);
        }
      }),
    );
  }
  if (region === detail) {
    const h = inspector.querySelector("#inspector-title");
    detail.prepend(el("h3", h.textContent));
    h.textContent = outside && (writeRegion === region || outside.kept) ? (outside.kept ? "Reviewing session text" : outside.opened ? `${outside.document} changed outside the studio` : `Not written to ${outside.document}`) : `Saved revision ${saved.revision}`;
    detail.prepend(box);
  }
  else region.append(box);
}
function showDetail() {
  detail.replaceChildren();
  const r = current();
  const target = ui.target;
  const text = targetText();
  const h = inspector.firstChild;
  h.textContent = ui.batch
    ? `${ui.batch.size} selected`
    : r
      ? `${cap(r.kind)} · ${cap(r.severity)}`
      : target === "document"
        ? "Document"
        : target
          ? "Draft selection"
          : "Unplaced remark";
  const wrap = el("div", null, "tools");
  detail.append(wrap);
  if (!ui.mode) {
    const badge = r && routeBadge(r.origin, null, r.id);
    if (badge) detail.prepend(badge);
    appendNeighbors(detail, doc());
  }
  const add = (label, fn, primary = false) =>
    wrap.append(button(label, fn, primary ? "primary" : ""));
  const mode = openMode;
  if (ui.mode === "keys") {
    h.textContent = "Keyboard shortcuts";
    detail.replaceChildren(
      el(
        "p",
        "[ / ]: previous / next file. J / K: next / previous remark. A: accept. R: reject. D: defer. C: comment. E: edit. G: ask agent.",
      ),
      el(
        "p",
        "Arrow keys move through the draft. Esc closes a form. Ctrl+Enter submits. Ctrl+S saves. Ctrl+Z undoes; Ctrl+Shift+Z or Ctrl+Y redoes. On Mac use ⌘ instead of Ctrl.",
      ),
      button("Close", () => mode(null)),
    );
    if (view.argument && !view.argument.reading) detail.insertBefore(el("p",
      "In Argument, choose an element or relation and press G to request an edit preview. Ctrl+Enter requests a preview; it never applies one. Esc closes the form."), detail.lastChild);
    return;
  }
  if (ui.mode === "confirm-clean") {
    const u = ui.judging;
    h.textContent = "Record no findings?";
    detail.replaceChildren(
      el(
        "p",
        `${u.document}: ${ui.conflicting}. CERT will still report ${ui.blockers} outstanding blocking finding${ui.blockers === 1 ? "" : "s"}. Record ‘no findings’ anyway?`,
      ),
      button("Record no findings", () =>
        act({ type: "judge", unit: u.id, verdict: "clean" }),
      ),
      button("Cancel", () => mode(null)),
    );
    return;
  }
  if (ui.mode === "findings") {
    const u = ui.judging;
    h.textContent = "Cite the findings";
    const boxes = [];
    detail.replaceChildren(
      el("p", `Which remarks support your judgment of ${u.document}?`),
    );
    for (const n of view.remarks.filter(
      (n) => n.document === u.document && !n.turn && !n.endorsement,
    )) {
      const c = el("input");
      c.type = "checkbox";
      c.value = n.id;
      const l = el("label");
      l.append(c, " " + n.text);
      detail.append(l);
      boxes.push(c);
    }
    detail.append(
      button("Record findings", () =>
        act({
          type: "judge",
          unit: u.id,
          verdict: "finding",
          remarks: boxes.filter((c) => c.checked).map((c) => c.value),
        }),
      ),
      button("Cancel", () => mode(null)),
    );
    return;
  }

  if (ui.mode === "settings") {
    h.textContent = "Agent settings";
    settingsForm();
    return;
  }
  const ids = ui.batch ? [...ui.batch] : r ? [r.id] : [];
  const replaces = (rows) =>
    Object.fromEntries(
      rows.filter((n) => n.decision).map((n) => [n.id, n.decision]),
    );
  const seen = replaces(ids.map((id) => view.remarks.find((n) => n.id === id)));
  const decide = (decision) =>
    !ui.batch && r && ui.reverting === r.id
      ? act({type: "revert", remark: r.id, decision})
      : act({
      type: "decide",
      select: { ids },
      replaces: seen,
      decision,
    });
  if (!ui.batch) {
    if (r) {
      detail.prepend(
        el("p", r.text, "selected-text"),
        el(
          "p",
          `From ${actor(r)} · ${decisionText(r)}${r.reason ? " · " + r.reason : ""}`,
          "meta",
        ),
      );
      if (r.before)
        detail.insertBefore(
          el(
            "p",
            r.whole_document ? `On: ${r.document} (whole document)` : r.applied_present
              ? `Applied: “${r.before}” → “${r.proposal?.suggestion?.replacement ?? view.remarks.find((n) => n.proposal?.id === r.action.apply.proposal)?.proposal.suggestion.replacement ?? r.after}”`
              : r.anchor.kind === "section"
                ? `On: section “${r.anchor.heading}” (${doc().blocks.filter((b) => b.section === r.section).length} blocks, marked in the draft)`
                : r.position?.changed_by && r.before !== r.after
                  ? `The text “${r.before}” was changed to “${r.after}”. Decide against the earlier text or resolve it with the edit.`
                  : `On: “${r.before}”`,
            "anchor-text",
          ),
          wrap,
        );
    } else if (target !== "document") {
      detail.prepend(el("p", text || "Empty cell", "selected-text"));
    }
    const span = codeSpan(doc(), target);
    const location = span ? `bytes [${span[0]}, ${span[1]})` :
      target === "document" ? `whole document, ${doc().bytes} bytes` : target || "no current location";
    detail.prepend(el("p", `${ui.doc}: ${location}`, "selection-location"));
    if (r?.severity === "blocking" && !r.closed && !r.endorsement)
      detail.insertBefore(el("p", "Blocking finding. Acceptance acknowledges it but leaves it open.", "attention"), wrap);
  }
  const cited = r?.cites?.map(id => view.remarks.find(n => n.id === id));
  const supports = !cited ? view.support : cited.every(n => n.closed)
    ? view.support.filter(([key]) => cited.some(n => key === "disposition:" + n.decision?.id)) : [];
  if (cited) detail.insertBefore(el("p", `Cites: ${cited.map(n => `“${n.text}” (${state(n)})`).join("; ")}`), wrap);
  if (ui.mode === "revert") {
    const proposal = view.remarks.find(n => n.proposal?.id === r.action.apply.proposal);
    const before = proposal?.turn?.text ?? proposal?.before ?? r.before;
    detail.insertBefore(el("p", `Decide again. Text returns to “${before}”.`), wrap);
    add("Accept, text reverted", () => decide("accept"));
    add("Reject…", () => mode("reject", r.id));
    add("Defer…", () => mode("defer", r.id));
    if (supports.length) add("Resolve…", () => mode("resolve", r.id));
    add("Cancel", () => mode(null));
    return;
  }
  if (ui.mode) {
    const repeat = ui.mode === "ask" ? ui.repeat : null;
    if (ui.mode === "ask") ui.repeat = null;
    if (ui.mode === "ask" && (!target || doc().kind === "binary" || !view.settings?.defaults)) {
      wrap.append(el("p", "This request can no longer be sent. Check the current selection and agent settings.", "attention"),
        button("Close", () => mode(null)));
      return;
    }
    const form = el("form");
    wrap.replaceWith(form);
    const textArea = el("textarea");
    textArea.rows = 3;
    const m = ui.mode;
    textArea.required = m !== "edit";
    const draftKey = JSON.stringify([ui.doc, ui.target, ui.remark, ids, m,
      m === "waive" ? ui.judging.id : m === "ask" ? doc().sha256 : null]);
    const entry = drafts.get(draftKey) || {};
    textArea.value = entry.value ?? (m === "edit" ? text : "");
    form.dataset.draftKey = draftKey;
    let task = entry.task || repeat?.task || (view.argument ? "explain" : "propose"),
      chosen = entry.chosen || view.settings?.defaults;
    const remember = () => {
      if (
        !destination.value &&
        (m === "edit" ? textArea.value === text : !textArea.value)
      ) {
        drafts.delete(draftKey);
        return;
      }
      drafts.set(draftKey, {
        where: r
          ? `“${r.text}”`
          : `${ui.doc}: ${ui.target === "document" ? "the whole document" : text}`,
        ui: { ...ui, batch: ui.batch && new Set(ui.batch) },
        value: textArea.value,
        to: destination.value,
        support: support.value,
        task,
        chosen,
      });
    };
    form.oninput = remember;
    const destination = el("input");
    const support = el("select");
    destination.value = entry.to || "";
    if (m === "waive") {
      for (const k of ["mechanical", "sampled", "excluded"]) support.add(new Option(cap(k), k));
      if (entry.support) support.value = entry.support;
      form.append(field("Waiver class", support));
    }
    if (m === "ask") {
      h.textContent = "Ask agent";
      form.className = "agent-form";
      const outcome = el("p", null, "agent-outcome");
      outcome.setAttribute("aria-live", "polite");
      const setTask = v => {
        task = v;
        textArea.required = v === "propose";
        const reply = {
          propose: "a complete replacement to compare",
          explain: "an explanation",
          summarise: "a summary that preserves uncertainty",
          questions: "questions to investigate",
          diagram: "an interactive diagram and a short explanation",
        }[v];
        outcome.textContent = `Ask for ${reply}. The response is saved as a note; it neither edits the draft nor records a judgment.`;
        textArea.placeholder = textArea.required ? "Describe the change you want" : "Optional focus or constraint for the agent";
      };
      setTask(task);
      detail.replaceChildren(reviewScope(doc(), target, text), form);
      const tasks = ["explain", "summarise", "questions"];
      if (!replaying) tasks.push("diagram");
      if (!view.argument) tasks.unshift("propose");
      form.append(field("Agent task", select("Agent task", tasks.map(t => [t, taskLabel(t)]), task,
        v => { setTask(v); remember(); })), outcome);
      selectionFields(form, view.settings, chosen, (v, changed) => {
        chosen = v;
        if (changed) remember();
      });
      if (repeat && !entry.value) {
        textArea.value = repeat.request || "";
        remember();
      }
    }
    form.append(
      field(
        {
          ask: "Request",
          edit: "Replacement",
          comment: "Comment",
          reject: "Reason for rejection",
          defer: "Reason for deferral",
          resolve: "Resolution reason",
          waive: "Reason for waiving this item",
        }[m],
        textArea,
      ),
    );
    if (m === "defer") {
      destination.required = true;
      form.append(field("Work item or release", destination));
    }
    if (m === "resolve") {
      for (const [key, label] of supports)
        support.add(new Option(label, key));
      if (entry.support) support.value = entry.support;
      form.append(field("Resolution support", support));
    }
    const submit = el(
      "button",
      {
        ask: "Send request",
        edit: "Replace text",
        comment: "Add comment",
        reject: "Reject",
        defer: "Defer",
        resolve: "Resolve",
        waive: "Record waiver",
      }[m],
      "primary",
    );
    if (m === "ask") {
      requestLimits(form, textArea);
      form.append(agentError());
      submit.dataset.ask = "";
      submit.disabled = waiting || !chosen;
    }
    form.append(
      submit,
      button("Cancel", () => {
        if (drafts.has(draftKey) && !confirm(`Discard this ${m === "ask" ? "request" : m}?`)) return;
        drafts.delete(draftKey);
        mode(null);
        render();
      }, "cancel-form"),
    );
    const revision = view.revision;
    form.onsubmit = (e) => {
      e.preventDefault();
      if (m === "ask") {
        if (waiting || !chosen || !form.isConnected) return;
        if (revision !== view.revision || target !== ui.target) {
          const issue = form.querySelector(".agent-error");
          issue.textContent = "The review changed. Press Esc, select the current source and reopen Ask agent before sending.";
          issue.scrollIntoView({block:"nearest"});
          return;
        }
      }
      formSubmission = draftKey;
      const value = textArea.value;
      switch (m) {
        case "waive":
          act({ type: "waive", unit: ui.judging.id, class: support.value, reason: value });
          break;
        case "ask":
          act({
            type: "ask",
            task,
            remark: r?.id || null,
            selection: chosen,
            document: ui.doc,
            target,
            request: value,
          });
          break;
        case "edit":
          act({ type: "edit", document: ui.doc, target, text: value });
          break;
        case "comment":
          act({
            type: "comment",
            document: ui.doc,
            target: target || "document",
            remark: r?.id || null,
            text: value,
          });
          break;
        case "resolve": {
          const [kind, id] = support.value.split(":");
          decide({ resolve: { reason: value, support: { [kind]: id } } });
          break;
        }
        default:
          decide({
            [m]:
              m === "defer"
                ? { reason: value, to: destination.value }
                : { reason: value },
          });
      }
    };
    return;
  }
  const selected = ids.map((id) => view.remarks.find((n) => n.id === id));
  const proposals = [];
  function preview(n, owner) {
    const group = el("section", null, "response");
    if (ui.batch) detail.insertBefore(group, wrap);
    else detail.append(group);
    if (n.turn && !ui.batch) {
      const agent = view.origins.find(o => o.id === n.origin)?.agent;
      const heading = el("h3", `Agent ${n.kind}`);
      heading.tabIndex = -1;
      const context = el("details", null, "answer-source");
      context.append(el("summary", "Request and submitted source"),
        el("p", `Task: ${taskLabel(n.turn.task)}. ${n.turn.request || "No additional request."}`),
        el("p", `${n.document} / ${n.anchor.id || "original passage"}`, "meta"),
        el("pre", n.turn.text));
      if (n.anchor.sha256) context.append(el("p", `Selection SHA-256: ${n.anchor.sha256}`, "binding"));
      group.append(heading, el("p", agent ? agentLabel(agent) : actor(n), "meta"), context);
      const badge = routeBadge(n.origin, null, n.id);
      if (badge) group.insertBefore(badge, context);
      if (Array.isArray(n.turn.tools) && n.turn.tools.length)
        group.append(el("p", "MCP tools consulted: " + n.turn.tools.join(", "), "meta consulted"));
      if (!replaying && n.turn.task === "diagram" && n.turn.book)
        group.append(button("Open diagram", () => showDiagram(n)));
      if (n.position?.changed_by || !n.target)
        group.append(el("p", "The source changed or can no longer be located. Compare the submitted text before using this answer.", "attention"));
      else if (!owner.applied_present)
        group.append(el("p", n.proposal && view.mutate && n.applicable ?
          "Compare the replacement. Applying it changes the working draft, not the file." :
          "Check the answer against the source. It is not a judgment.", "meta"));
    }
    group.dataset.answer = n.id;
    if (n.proposal) {
      const diff = el("div", null, "diff");
      diff.dataset.answer = n.id;
      diff.append(
        el("small", "Before"),
        el("del", n.turn?.text ?? n.before),
        el("small", "After"),
        el("ins", Object.values(n.proposal.suggestion)[0]),
      );
      if (n.line_diff?.lines?.length) {
        const full = el("details");
        full.append(el("summary", "Full before and after"), ...diff.children);
        const lines = el("pre");
        lines.textContent = n.line_diff.lines
          .filter((l) => l.kind !== "context")
          .map((l) => `${l.kind === "added" ? "+" : "−"} ${l.text}`)
          .join("\n");
        if (n.line_diff.truncated)
          lines.append("\n… See full before and after");
        diff.append(lines, full);
      }
      group.append(diff);
      if (n.applicable) proposals.push({ owner, n, diff });
    } else if (n.turn) group.append(el("p", n.text, "answer"));
    const reason = owner.applied_present
      ? owner.action.apply.proposal === n.proposal?.id
        ? "Applied to the draft."
        : null
      : n.proposal_issue || n.turn?.reason;
    if (reason) group.append(el("p", reason, "meta"));
    if (
      n.turn &&
      n.target &&
      !ui.batch &&
      actionName(owner.action) !== "apply"
    ) {
      const controls = el("div", null, "tools");
      group.append(controls);
      const add = (label, fn) => controls.append(button(label, fn));
      if (view.settings?.defaults && target && !waiting && doc().kind !== "binary" &&
          !(view.argument && n.turn.task === "propose"))
        add("Ask again", () => {
          ui.repeat = n.turn;
          mode("ask");
        });
      if (view.mutate && !view.argument && target && doc().editable)
        add("Edit with this text", () => {
          mode("edit");
          const t = detail.querySelector("textarea");
          t.value = n.text;
          t.dispatchEvent(new Event("input", { bubbles: true }));
        });
    }
  }
  for (const n of selected) {
    if (ui.batch)
      detail.insertBefore(
        el("p", `${n.text} · ${decisionText(n)}`, "batch-remark"),
        wrap,
      );
    else if (answers(n).length)
      detail.append(el("h3", `Agent answers (${answers(n).length})`));
    if (n.proposal) preview(n, n);
    for (const answer of answers(n).reverse())
      if (!ui.batch || answer.proposal) preview(answer, n);
  }
  function revertControls(n, group) {
    if (!view.mutate || view.argument || !n.applied_present) return;
    const previous = view.undo_apply[n.id];
    if (previous)
      group.append(button(`Undo apply (back to ${state(previous)}${previous.decided_by ? " by " + previous.decided_by : ""})`, () => act({ type: "undo" })));
    if (n.revert_conflict)
      group.append(el("p", n.revert_conflict));
    else if (n.dependent)
      group.append(el("p", `A finding on ${n.document} was resolved with this change. Change that decision first.`));
    else {
      const proposal = view.remarks.find(r => r.proposal?.id === n.action.apply.proposal);
      const before = proposal?.turn?.text ?? proposal?.before ?? n.before;
      if (n.published_decision)
        group.append(button("Revert text and decide again", () => {
          ui.remark = n.id;
          mode("revert", n.id);
        }));
      else group.append(button(`Revert text to “${before?.slice(0, 70) || "earlier text"}” (remark becomes undecided)`, () => act({type:"revert",remark:n.id})));
    }
  }
  if (!ui.batch && !r)
    for (const n of answers(null).reverse()) {
      preview(n, n);
      revertControls(n, detail.lastChild);
    }
  const decided = selected.filter((n) => n.decision);
  if (ui.batch && decided.length)
    detail.insertBefore(
      el(
        "p",
        `${decided.length} of ${ids.length} already decided. A new decision replaces the decisions listed above.`,
      ),
      wrap,
    );

  const missing = view.remarks.filter(
    (n) => n.document === ui.doc && n.applied_present === false,
  );
  if (missing.length && !ui.batch) {
    detail.append(
      el(
        "p",
        `Not in this version: ${missing.map(n => `“${n.text}”`).join("; ")}.`,
      ),
    );
    const rows = missing.filter((n) => n.restorable);
    if (view.mutate && !view.argument && rows.length) {
      const box = el("details");
      box.append(
        el("summary", `Restore earlier text changes (${rows.length})`),
      );
      for (const n of rows) {
        const p = view.remarks.find(
          (x) => x.proposal?.id === n.action.apply.proposal,
        );
        box.append(
          el(
            "p",
            `Before: ${p.turn?.text ?? p.before} · After: ${Object.values(p.proposal.suggestion)[0]}`,
          ),
        );
      }
      box.append(
        button("Restore as one new edit", () =>
          act({
            type: "restore_text",
            document: ui.doc,
            remarks: rows.map((n) => n.id),
          }),
        ),
      );
      detail.append(box);
    }
  }
  const applied = selected.some((n) => n.applied_present);
  if (applied) {
    if (!ui.batch) revertControls(r, wrap);
  } else {
    const apply = (rows) => {
      if (
        rows.some(({ n }) => n.target === "document") &&
        !confirm("Replace the whole document with the proposed text?")
      )
        return;
      act({
        type: "decide",
        select: { ids: rows.map((p) => p.owner.id) },
        replaces: replaces(rows.map((p) => p.owner)),
        decision: {
          apply: {
            proposals: Object.fromEntries(
              rows.map((p) => [p.owner.id, p.n.proposal.id]),
            ),
          },
        },
      });
    };
    if (view.mutate && !view.argument && proposals.length) {
      if (!ui.batch) {
        for (const p of proposals) {
          if (p.owner.action?.apply) continue;
          if (p.owner.decision)
            p.diff.append(el("p", `This replaces ${decisionText(p.owner)}`));
          const instead = {
            reject: "the rejection",
            defer: "the deferral",
            resolve: "the resolution",
            accept: "acceptance",
          }[actionName(p.owner.action)];
          p.diff.append(
            button(
              instead ? `Apply instead of ${instead}` : "Apply proposal",
              () => apply([p]),
            ),
          );
        }
      } else if (
        new Set(proposals.map((p) => p.owner.id)).size === proposals.length &&
        proposals.length === ids.length
      ) {
        const ordered = [...proposals].sort(
          (a, b) => a.n.position.span.start - b.n.position.span.start,
        );
        if (
          ordered.some(
            (p, i) =>
              i &&
              (p.n.position.span.start < ordered[i - 1].n.position.span.end ||
                p.n.position.span.start ===
                  ordered[i - 1].n.position.span.start),
          )
        )
          detail.insertBefore(
            el("p", "These changes overlap. Select one of them to apply."),
            wrap,
          );
        else add(`Apply ${proposals.length} proposals`, () => apply(proposals));
      }
    }
    if (!ui.batch && r?.endorsement) {
      add("Withdraw finding…", () => mode("reject"));
      if (supports.length) add("Resolve…", () => mode("resolve"));
      else detail.append(el("p", "Resolve is available once the cited remarks are closed."));
    } else if (ids.length) {
      if (selected.some((n) => !n.action || actionName(n.action) !== "accept"))
        add(
          ui.batch
            ? `Accept ${ids.length} remarks`
            : r.decision
              ? "Accept instead"
              : "Accept as-is",
          () => decide("accept"),
          true,
        );
      add("Reject…", () => mode("reject"));
      add("Defer…", () => mode("defer"));
      if (supports.length) add("Resolve…", () => mode("resolve"));
    }
  }
  if (!ui.batch) {
    add("Comment", () => mode("comment"));
    if (!view.argument && !r?.endorsement && target && doc().editable && view.mutate && (target !== "document" || doc().kind === "code"))
      add("Edit text", () => mode("edit"));
    if (!r?.endorsement && target && !view.settings && doc().kind !== "binary")
      detail.append(el("p", "ACP assistance is unavailable in this session. You can still add a comment.", "meta"));
    if (!r?.endorsement && target && doc().kind !== "binary" && view.settings) {
      if (view.settings.defaults) {
        const ask = button("Ask agent", () => mode("ask"));
        ask.dataset.ask = "";
        ask.disabled = waiting;
        wrap.append(ask);
      } else detail.append(el("p", unavailableAgent(view.settings), "meta"));
    }
    const nav = el("div", null, "phone-nav");
    nav.append(
      button("Previous", () => relative(-1)),
      button("Next", () => relative(1)),
    );
    detail.prepend(nav);
    const cs = view.comments.filter(
      ({ comment: c, document: d, target: t }) =>
        (r && c.target.remark === r.id) ||
        (d === ui.doc &&
          ((target && t === target) || (target === "document" && t == null))),
    );
    for (const { comment: c, target: t } of cs) {
      detail.append(
        el(
          "p",
          `${view.actors.find(a => a.id === c.actor)?.user || "Reviewer"}${!t && c.target.anchor ? " (earlier version)" : ""}: ${c.text}`,
          "comment",
        ),
      );
    }
  }
  receipt(detail);
}
function focusAnswer(id) {
  const heading = detail.querySelector(`.response[data-answer="${CSS.escape(id)}"] h3`);
  if (!heading) return;
  heading.focus({preventScroll:true});
  heading.scrollIntoView({block:"start"});
}
const taskLabel = task => ({
  diagram: "Explain with diagram", propose: "Propose refinement", explain: "Explain", summarise: "Summarize", questions: "Questions",
})[task];
const agentLabel = v => `${v.harness} / ${v.model} (${[v.effort, v.speed].filter(Boolean).join(", ")})`;
function unavailableAgent(settings) {
  return settings.harnesses.some(h => h.enabled)
    ? "No model selected. Add a model in Agent settings and save the defaults."
    : "No enabled ACP harness. Ask the host to configure one before requesting help.";
}
function agentError() {
  const message = el("p", null, "agent-error");
  message.setAttribute("role", "alert");
  return message;
}
function requestLimits(form, input) {
  const size = el("p", null, "request-size meta");
  size.id = form.closest(".argument-properties") ? "case-request-size" : "review-request-size";
  input.setAttribute("aria-describedby", size.id);
  const encoder = new TextEncoder();
  const update = () => {
    const bytes = encoder.encode(input.value).length;
    const problem = bytes > 16384 ? "Shorten the request to 16 KiB or less." :
      input.required && !input.value.trim() ? "Enter a request." : "";
    size.textContent = `${bytes.toLocaleString("en-US")} of 16,384 request bytes${input.required ? " (required)" : " (optional)"}`;
    size.classList.toggle("attention", bytes > 16384);
    input.setCustomValidity(problem);
  };
  input.addEventListener("input", update);
  form.addEventListener("change", update);
  update();
  form.append(size);
}
function reviewScope(d, target, text) {
  const scope = el("div", null, "agent-scope");
  const whole = target === "document";
  const encoder = new TextEncoder();
  const ranges = new Map();
  const range = id => {
    if (id === "document") return [0, d.bytes];
    const span = codeSpan(d, id);
    if (span) return span;
    if (!ranges.has(id)) {
      const [blockId, ordinal] = id.split("-e");
      const b = d.blocks[Number(blockId.slice(1)) - 1];
      const item = ordinal ? b.elements.find(e => e.id === id) : b;
      const start = item.byte_start ?? item.start;
      ranges.set(id, [start, item.end ?? start + encoder.encode(item.text).length, item.kind]);
    }
    return ranges.get(id);
  };
  const [start, end, kind = target.startsWith("s") ? "source" : "block"] = range(target);
  const label = whole ? `Whole document (${d.bytes} bytes)` : `${cap(kind)} ${target}, bytes [${start}, ${end})`;
  scope.append(el("strong", label), el("p", d.status === "deleted" ? `${d.path} (deleted file, baseline)` : d.path, "meta"));
  if (!whole) scope.append(el("pre", text || "Empty selection"));
  const remarks = whole ? "all remarks on this document" :
    "remarks whose targets touch or overlap these bytes";
  scope.append(el("p", `Includes ${remarks}, even hidden remarks and earlier agent answers. Review comments are excluded.`));
  if (view.settings?.enable_mcp)
    scope.append(el("p", "The agent can also read workspace data through " + view.mcp_servers.join(", ") + ".", "attention"));
  const inspect = el("details", null, "scope-remarks");
  inspect.append(el("summary", "Inspect remark context"));
  const notes = view.remarks;
  inspect.ontoggle = () => {
    if (!inspect.open || inspect.childElementCount > 1) return;
    const unplaced = el("details");
    for (const n of notes) {
      if (n.document !== d.path) continue;
      if (!whole) {
        if (!n.target) {
          unplaced.append(el("p", `${n.id}: ${n.text}`));
          continue;
        }
        // The service compares the complete target ranges, including touching endpoints.
        const [from, to] = range(n.target);
        if (from > end || to < start) continue;
      }
      inspect.append(el("p", `${n.id}: ${n.text}`));
    }
    if (inspect.childElementCount === 1) inspect.append(el("p", "No matching remarks shown."));
    if (unplaced.childElementCount) {
      unplaced.prepend(el("summary", "Unplaced remarks: the host checks these anchors separately"));
      inspect.append(unplaced);
    }
  };
  scope.append(inspect, el("p", "The selected agent harness may send this material to a remote provider.", "attention"));
  const source = el("details");
  source.append(el("summary", "Source and ACP limits"),
    el("p", `Document SHA-256: ${d.sha256}`, "binding"),
    el("p", "The agent receives the source text, remarks and request within a 16 MiB limit. " +
      (view.settings?.enable_mcp ? "The provider may receive results from the supplied read-only MCP tools." : "Tool use is disabled.")));
  scope.append(source);
  return scope;
}
function selectionFields(container, settings, initial, change) {
  const group = el("div", null, "choices");
  container.append(group);
  let choice = initial || {};
  function update(keyToFocus) {
    group.replaceChildren();
    const all = settings.harnesses.filter((h) => h.enabled && h.models.length);
    const h = all.find((h) => h.id === choice.harness) || all[0];
    if (!h) {
      group.append(el("p", unavailableAgent(settings), "attention"));
      change(null);
      return;
    }
    const m = h.models.find((m) => m.id === choice.model) || h.models[0];
    const effort = m.efforts.includes(choice.effort)
      ? choice.effort
      : m.default_effort;
    const speed = ["codex", "pi", "omp"].includes(h.id) && /(^|\/)gpt-/.test(m.id);
    choice = { harness: h.id, model: m.id, effort, ...(speed && choice.speed ? {speed:choice.speed} : {}) };
    change(choice, !!keyToFocus);
    for (const [label, values, key] of [
      ["Harness", all.map(h => [h.id, h.id.startsWith("role.") ? h.models[0].label : h.id]), "harness"],
      ["Effort", m.efforts.map((e) => [e, e]), "effort"],
      ["Model", h.models.map((m) => [m.id, m.label]), "model"],
      ...(speed ? [["Speed", [["", "Default"], ["standard","Standard"], ["fast","Fast"], ["ultrafast","Ultrafast"]], "speed"]] : []),
    ])
      group.append(
        field(
          label,
          select(label, values, choice[key] ?? "", (v) => {
            choice = { ...choice, [key]: v };
            update(label);
          }),
        ),
      );
    group.append(el("p", agentLabel(choice), "agent-choice-label meta"));
    if (keyToFocus) group.querySelector(`[aria-label="${keyToFocus}"]`).focus();
  }
  update();
}
function settingsForm() {
  const settings = structuredClone(view.settings);
  const form = el("form");
  detail.replaceChildren(form);
  function draw() {
    form.replaceChildren();
    form.append(el("p", "Defaults apply to new requests in this session. The host chooses the commands. Discover models starts the harness without sending draft text.", "meta"),
      el("h3", "Session defaults"));
    selectionFields(
      form,
      settings,
      settings.defaults,
      (v) => (settings.defaults = v),
    );
    if (!replaying) {
      const servers = view.mcp_servers || [];
      const toggle = el("input");
      toggle.type = "checkbox";
      toggle.checked = !!settings.enable_mcp;
      toggle.disabled = !servers.length && !toggle.checked;
      toggle.onchange = () => { settings.enable_mcp = toggle.checked; };
      const label = el("label", null, "mcp-toggle");
      label.append(toggle, "Use read-only MCP tools");
      const help = el("p", servers.length ?
        "Available servers: " + servers.join(", ") + ". The agent may send workspace results to its provider." :
        "No read-only MCP servers are available on this host.", "meta");
      help.id = "mcp-help";
      toggle.setAttribute("aria-describedby", help.id);
      form.append(label, help);
    }
    for (const h of settings.harnesses) {
      if (h.id.startsWith("role.")) continue;
      const box = el("details");
      box.append(el("summary", h.id + (h.enabled ? " models" : " models (disabled)")));
      if (!h.enabled) {
        box.append(el("p", "This harness is disabled. Choose an enabled harness or contact the host."));
        form.append(box);
        continue;
      }
      const issue = agentError();
      for (const m of h.models)
        box.append(
          el("p", m.label),
          button("Remove " + m.label, () => {
            h.models = h.models.filter((x) => x !== m);
            draw();
          }),
        );
      const name = el("input"),
        efforts = el("input");
      efforts.value = "low, medium, high";
      box.append(
        field("Model ID", name),
        field("Efforts, comma separated", efforts),
        button("Add model", () => {
          const levels = efforts.value
            .split(",")
            .map((x) => x.trim())
            .filter(Boolean);
          if (!name.value.trim() || !levels.length || new Set(levels).size !== levels.length ||
              h.models.some(m => m.id === name.value.trim())) {
            issue.textContent = "Enter a new model ID and at least one effort. Remove duplicate efforts.";
            return;
          }
          h.models.push({
            id: name.value.trim(),
            label: name.value.trim(),
            efforts: levels,
            default_effort: levels[0],
          });
          draw();
        }),
        button("Discover models", async e => {
          const discover = e.currentTarget;
          discover.disabled = true;
          discover.textContent = "Discovering models…";
          issue.textContent = "";
          box.querySelector('[aria-label="Discovered models"]')?.remove();
          try {
            const choices = await post({ type: "discover", harness: h.id });
            if (!choices.length) {
              issue.textContent = "The harness listed no models. Enter a model ID manually.";
              return;
            }
            box.append(
              select(
                "Discovered models",
                [
                  ["", "Choose a model"],
                  ...choices.map((m) => [m.id, m.label]),
                ],
                "",
                (v) => (name.value = v),
              ),
            );
          } catch (e) {
            issue.textContent = e.message;
          } finally {
            discover.disabled = false;
            discover.textContent = "Discover models";
          }
        }), issue,
      );
      form.append(box);
    }
    form.append(
      agentError(),
      el("button", "Save defaults", "primary"),
      button("Cancel", () => {
        ui.mode = null;
        showDetail();
      }),
    );
  }
  form.onsubmit = (e) => {
    e.preventDefault();
    act({ type: "settings", settings });
  };
  draw();
}
draft.onkeydown = (e) => {
  if (!["ArrowDown", "ArrowUp", "ArrowRight", "ArrowLeft"].includes(e.key))
    return;
  e.preventDefault();
  e.stopPropagation();
  const nodes = [...draft.querySelectorAll("[data-target]")];
  const i = nodes.findIndex((n) => n.dataset.target === ui.target);
  const id =
    nodes[
      Math.max(
        0,
        Math.min(
          nodes.length - 1,
          i + (["ArrowDown", "ArrowRight"].includes(e.key) ? 1 : -1),
        ),
      )
    ]?.dataset.target;
  if (id) {
    pick(id, visible().find((r) => r.target === id)?.id);
    draft.focus({ preventScroll: true });
  }
};
let lastTextBlur = -Infinity;
document.addEventListener("focusout", (e) => {
  if (e.target.matches("textarea,input,select"))
    lastTextBlur = performance.now();
});
document.addEventListener("keydown", (e) => {
  if (!drawer.hidden) {
    if (e.key === "Escape" && !e.defaultPrevented) { e.preventDefault(); closeDiagram(); }
    return;
  }
  if (dialog.open || !view || e.altKey || e.defaultPrevented || e.isComposing) return;
  const k = e.key.toLowerCase(),
    field = e.target.closest("input,textarea,select,[contenteditable=true]"),
    mod = e.ctrlKey || e.metaKey;
  if (mod && k === "s") {
    e.preventDefault();
    if (!busy) save();
    return;
  }
  if (busy) return;
  if (main.classList.contains("shaping") && !(mod && !field && ["z", "y"].includes(k))) {
    argumentKey(e, k, mod, field);
    return;
  }
  if (mod && k === "enter" && detail.querySelector("form")) {
    e.preventDefault();
    detail.querySelector("form").requestSubmit();
    return;
  }
  if (k === "escape" && ui.mode) {
    e.preventDefault();
    openMode(null);
    lastTextBlur = -Infinity;
    return;
  }
  if (!field && !ui.mode && !mod && (k === "[" || k === "]") && view.documents.length > 1) {
    e.preventDefault();
    stepFile(k === "]" ? 1 : -1);
    return;
  }
  if (
    field ||
    ui.mode ||
    (e.target === document.body && performance.now() - lastTextBlur < 350)
  )
    return;
  if (mod) {
    if (k === "z" || k === "y") {
      e.preventDefault();
      $(k === "y" || e.shiftKey ? "redo" : "undo").click();
    }
    return;
  }
  if (["j", "k", "arrowdown", "arrowup"].includes(k)) {
    e.preventDefault();
    relative(k === "j" || k === "arrowdown" ? 1 : -1);
    return;
  }
  const label = {
    a: "Accept as-is",
    r: "Reject…",
    d: "Defer…",
    c: "Comment",
    e: "Edit text",
    g: "Ask agent",
  }[k];
  if (label) {
    const b = [...detail.querySelectorAll("button")].find(
      (b) => b.textContent === label,
    );
    if (b) {
      e.preventDefault();
      b.click();
    }
  }
});
load();
