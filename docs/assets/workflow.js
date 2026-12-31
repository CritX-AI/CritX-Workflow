(() => {
  "use strict";

  const root = document.documentElement;
  const marker = document.lastChild;
  const inspectSource = marker?.nodeType === Node.COMMENT_NODE && marker.data.startsWith("regen-source-binding/1 ");
  const decorateProse = !inspectSource;
  const { key: preferencesKey, defaults, preferences, scheme, applyTheme } = documentationReading;
  const reading = document.querySelector("[data-reading-controls]");
  const theme = reading?.querySelector("[data-reading-theme]");
  const spacing = reading?.querySelector("[data-reading-spacing]");
  const focus = reading?.querySelector("[data-reading-focus]");
  const motion = reading?.querySelector("[data-reading-motion]");
  const status = reading?.querySelector("[data-reading-status]");
  const applyReading = () => {
    applyTheme();
    root.dataset.readingSpacing = preferences.spacing;
    root.toggleAttribute("data-reading-focus", preferences.focus);
    if (theme) theme.value = preferences.theme;
    if (spacing) spacing.value = preferences.spacing;
    if (focus) focus.checked = preferences.focus;
    if (motion) motion.checked = preferences.motion;
    document.dispatchEvent(new Event("doc-reading-change"));
  };
  const saveReading = () => {
    let saved = true;
    try { sessionStorage.setItem(preferencesKey, JSON.stringify(preferences)); } catch { saved = false; }
    applyReading();
    if (status) status.textContent = saved ? "Reading options applied for this tab." : "Reading options applied to this page. Tab storage is unavailable.";
  };
  if (reading && theme && spacing) {
    reading.hidden = false;
    theme.addEventListener("change", () => { preferences.theme = theme.value; saveReading(); });
    spacing.addEventListener("change", () => { preferences.spacing = spacing.value; saveReading(); });
    focus?.addEventListener("change", () => { preferences.focus = focus.checked; saveReading(); });
    motion?.addEventListener("change", () => { preferences.motion = motion.checked; saveReading(); });
    reading.querySelector("[data-reading-reset]")?.addEventListener("click", () => {
      Object.assign(preferences, defaults);
      // The form's reset also resets what other components keep in it, such as term help.
      reading.querySelector("form")?.reset();
      saveReading();
    });
    // The options apply as they change; the form is never sent anywhere.
    reading.querySelector("form")?.addEventListener("submit", (event) => event.preventDefault());
  }
  scheme?.addEventListener("change", () => { if (preferences.theme === "system") applyReading(); });
  applyReading();
  for (const menu of document.querySelectorAll(".doc-reading, [data-assurance-menu]")) {
    document.addEventListener("keydown", (event) => {
      if (event.defaultPrevented || event.key !== "Escape" || !menu.open) return;
      event.preventDefault();
      menu.open = false;
      menu.querySelector("summary")?.focus();
    });
    const dismiss = (event) => {
      if (menu.open && !menu.contains(event.target)) menu.open = false;
    };
    document.addEventListener("click", dismiss);
    document.addEventListener("focusin", dismiss);
  }

  // Disclosures start where the layout shows them: the guide list beside the
  // article on wide screens, the section list as a rail when there is room.
  root.dataset.docJs = "";
  const navigation = document.querySelector(".workflow-nav");
  const sections = document.querySelector("[data-doc-toc]");
  const narrow = window.matchMedia?.("(max-width: 760px)");
  const rail = window.matchMedia?.("(min-width: 1180px)");
  const placeDisclosures = () => {
    if (navigation && narrow) navigation.open = !narrow.matches;
    if (sections && rail) sections.open = rail.matches;
  };
  narrow?.addEventListener?.("change", placeDisclosures);
  rail?.addEventListener?.("change", placeDisclosures);
  placeDisclosures();

  if (sections) {
    const links = Array.from(sections.querySelectorAll("a[href^='#']"));
    const closeBar = () => { if (!rail?.matches) sections.open = false; };
    sections.addEventListener("click", (event) => { if (event.target.closest?.("a[href^='#']")) closeBar(); });
    sections.addEventListener("keydown", (event) => {
      if (event.key !== "Escape" || rail?.matches || !sections.open) return;
      sections.open = false;
      sections.querySelector("summary")?.focus();
    });
    // Mark the section being read; the list remains ordinary links without it.
    const headings = links.map((link) => {
      try { return document.getElementById(decodeURIComponent(link.hash.slice(1))); } catch { return null; }
    });
    if ("IntersectionObserver" in window && headings.some(Boolean)) {
      let current = null;
      const mark = () => {
        const line = window.innerHeight * 0.3;
        let index = -1;
        headings.forEach((heading, position) => {
          if (heading && heading.getClientRects().length && heading.getBoundingClientRect().top <= line) index = position;
        });
        const next = links[index] ?? null;
        if (next === current) return;
        current?.removeAttribute("aria-current");
        next?.setAttribute("aria-current", "location");
        current = next;
        if (next && rail?.matches) {
          const list = sections.getBoundingClientRect();
          const item = next.getBoundingClientRect();
          if (item.top < list.top || item.bottom > list.bottom) sections.scrollTop += item.top - list.top - list.height / 2;
        }
      };
      const observer = new IntersectionObserver(mark, { rootMargin: "0px 0px -70% 0px", threshold: [0, 1] });
      headings.forEach((heading) => { if (heading) observer.observe(heading); });
      window.addEventListener("hashchange", mark);
      mark();
    }
  }

  const normalized = (text) => text.normalize("NFKC").toLowerCase().trim();
  const connectFilter = (input, clear, render) => {
    const update = () => {
      const query = normalized(input.value.slice(0, 200));
      clear.disabled = query.length === 0;
      render(query);
    };
    const reset = () => {
      input.value = "";
      update();
    };
    input.addEventListener("input", update);
    input.addEventListener("keydown", (event) => {
      if (event.key === "Escape") {
        event.preventDefault();
        reset();
      }
    });
    clear.addEventListener("click", () => {
      reset();
      input.focus();
    });
    update();
    return reset;
  };

  for (const panel of document.querySelectorAll("[data-project-filter]")) {
    const tools = panel.querySelector("div");
    const rows = Array.from(panel.querySelectorAll("tbody tr, details"), row => ({
      row, text: normalized(row.textContent),
    }));
    const reset = connectFilter(tools.querySelector("input"), tools.querySelector("button"), query => {
      let count = 0;
      for (const {row, text} of rows) {
        row.hidden = !text.includes(query);
        if (!row.hidden) count++;
      }
      tools.querySelector("output").value = count
        ? `${count} of ${rows.length} rows shown.` : "No matches. Clear the search to see all rows.";
    });
    panel.addEventListener("regen:reveal-passage", reset);
    tools.hidden = false;
  }

  for (const explorer of document.querySelectorAll("[data-structured-explorer]")) {
    const tools = explorer.querySelector("[data-structured-tools]");
    const input = tools?.querySelector("[data-structured-filter]");
    const clear = tools?.querySelector("[data-structured-filter-clear]");
    const count = tools?.querySelector("[data-structured-filter-count]");
    const fields = Array.from(explorer.querySelectorAll("[data-structured-pointer], [data-structured-entry]"));
    const nodes = fields.length ? fields : Array.from(explorer.querySelectorAll("[data-structured-panel]"));
    if (!input || !clear || !count || !nodes.length) continue;
    const records = nodes.map((node) => {
      const ownLabel = node.querySelector(":scope > summary, :scope > h2");
      return { node, text: normalized(`${node.dataset.structuredPointer ?? node.dataset.structuredEntry ?? ""} ${ownLabel?.textContent ?? node.textContent}`) };
    });
    const details = Array.from(explorer.querySelectorAll("details"));
    const subjectLinks = Array.from(explorer.querySelectorAll("[data-structured-subject]"));
    const relations = Array.from(explorer.querySelectorAll("[data-structured-relations] > li"));
    const filterables = [...nodes, ...subjectLinks.map((link) => link.parentElement), ...relations];
    let beforeFilter = null;
    const reset = connectFilter(input, clear, (query) => {
      if (query && beforeFilter === null) beforeFilter = details.map((node) => [node, node.open]);
      const matches = records.filter((record) => !query || record.text.includes(query));
      const visible = new Set(matches.map((record) => record.node));
      if (query) {
        for (const { node } of matches) {
          if (node.tagName === "DETAILS") node.open = true;
          let parent = node.parentElement?.closest("[data-structured-pointer]");
          while (parent && explorer.contains(parent)) {
            visible.add(parent);
            if (parent.tagName === "DETAILS") parent.open = true;
            parent = parent.parentElement?.closest("[data-structured-pointer]");
          }
        }
      }
      for (const node of nodes) node.hidden = !visible.has(node);
      if (!query && beforeFilter !== null) {
        for (const [node, open] of beforeFilter) node.open = open;
        beforeFilter = null;
      }
      if (!fields.length) {
        const visibleIds = new Set(matches.map(({ node }) => node.dataset.structuredPanel));
        for (const link of subjectLinks) {
          link.parentElement.hidden = !visibleIds.has(link.dataset.structuredSubject);
        }
        for (const relation of relations) {
          relation.hidden = Boolean(query) && !visibleIds.has(relation.dataset.source) && !visibleIds.has(relation.dataset.target);
        }
      }
      const kind = fields.length ? "fields" : "artifacts";
      count.textContent = query
        ? matches.length ? `${matches.length} of ${nodes.length} ${kind} match. Ancestors remain visible.` : `No ${kind} match. Clear the filter to restore this page.`
        : `${nodes.length} ${kind} on this page. Exact source downloads are unchanged.`;
    });
    input.maxLength = 200;
    tools.hidden = false;
    explorer.addEventListener("regen:reveal-passage", reset);
    const revealHash = () => {
      let id;
      try { id = decodeURIComponent(location.hash.slice(1)); } catch { return; }
      const target = id && document.getElementById(id);
      if (!target || !explorer.contains(target)) return;
      reset();
      let parent = target.closest("details");
      while (parent && explorer.contains(parent)) {
        parent.open = true;
        parent = parent.parentElement?.closest("details");
      }
      target.scrollIntoView({ block: "start" });
    };
    window.addEventListener("hashchange", revealHash);
    revealHash();
    let printState = null;
    window.addEventListener("beforeprint", () => {
      if (printState) return;
      printState = { hidden: filterables.map((node) => [node, node.hidden]), open: details.map((node) => [node, node.open]) };
      for (const node of filterables) node.hidden = false;
      for (const node of details) node.open = true;
    });
    window.addEventListener("afterprint", () => {
      if (!printState) return;
      for (const [node, hidden] of printState.hidden) node.hidden = hidden;
      for (const [node, open] of printState.open) node.open = open;
      printState = null;
    });
  }
  for (const journey of document.querySelectorAll("[data-doc-journey]")) {
    const panels = Array.from(journey.querySelectorAll("[data-journey-step]"));
    const transcript = journey.querySelector("[data-journey-transcript]");
    if (!panels.length || !transcript) continue;
    let selected = panels[0];
    let complete = false;
    const show = () => {
      panels.forEach((panel) => { panel.hidden = !complete && panel !== selected; panel.inert = panel.hidden; });
      transcript.textContent = complete ? "Show selected step" : "Show complete transcript";
    };
    journey.addEventListener("regen:diagram-select", (event) => {
      if (event.detail?.view !== "process") return;
      const match = panels.find((panel) => panel.dataset.journeyStep === event.detail.node);
      if (!match) return;
      selected = match; complete = false; show();
    });
    transcript.addEventListener("click", () => { complete = !complete; show(); });
    journey.addEventListener("regen:reveal-passage", (event) => {
      const step = event.target.closest("[data-journey-step]");
      if (step) { selected = step; show(); }
    });
    window.addEventListener("beforeprint", () => panels.forEach((panel) => { panel.hidden = false; panel.inert = false; }));
    window.addEventListener("afterprint", show);
    transcript.hidden = false; show();
  }

  for (const picker of document.querySelectorAll(".domain-compare")) {
    picker.addEventListener("regen:reveal-passage", (event) => {
      const panel = event.target.closest(".domain-panel");
      if (!panel) return;
      const choice = picker.querySelector(`input[aria-controls="${CSS.escape(panel.id)}"]`);
      if (choice) choice.checked = true;
    });
  }

  // Direct links and printing must not lose text inside a closed disclosure.
  const revealDocumentHash = () => {
    let target;
    try { target = document.getElementById(decodeURIComponent(location.hash.slice(1))); } catch { return; }
    if (!target) return;
    let details = target.closest("details");
    while (details) {
      details.open = true;
      details = details.parentElement?.closest("details");
    }
  };
  window.addEventListener("hashchange", revealDocumentHash);
  revealDocumentHash();
  let disclosurePrintState = null;
  window.addEventListener("beforeprint", () => {
    // A browser may announce one print twice; the first record holds the reader's state.
    if (disclosurePrintState) return;
    // Structured explorers and the native lineage own their print form and restoration.
    disclosurePrintState = Array.from(document.querySelectorAll(".workflow-content details"))
      .filter((node) => !node.closest("[data-structured-explorer], [data-rge-exploration], [data-rgd], [data-regen-showcase]"))
      .map((node) => [node, node.open]);
    disclosurePrintState.forEach(([node]) => { node.open = true; });
  });
  window.addEventListener("afterprint", () => {
    disclosurePrintState?.forEach(([node, open]) => { node.open = open; });
    disclosurePrintState = null;
  });

  // Etched cuts are static incisions in the identity's material, generated once.
  // The plain rule stays in the Mineral context and without the generator.
  if (window.CritxEtching && ["hephaestus", "ares"].includes(root.dataset.context)) {
    document.querySelectorAll("[data-etch]").forEach((slot, index) => {
      slot.replaceChildren(window.CritxEtching.render({
        brand: root.dataset.context, kind: "heading", seed: 4187 + index,
        complexity: slot.dataset.etch === "intricate" ? "intricate" : "calm",
      }));
      slot.dataset.etched = "";
    });
  }

  // Keep short machine tokens intact across hyphen breaks, normalize bare tables,
  // fit reference table columns, and attach whole-block and per-line/command copy controls.
  if (decorateProse) {
    for (const code of document.querySelectorAll(".workflow-content :is(p, li, dd, dt, summary, figcaption) > code")) {
      if (!code.closest("[data-rge-exploration], [data-rgd], [data-regen-showcase], .structured-explorer") && code.textContent.length <= 32) {
        code.dataset.whole = "";
      }
    }
    for (const table of document.querySelectorAll(".workflow-content table")) {
      if (table.closest(".table-scroll, [data-rge-exploration], [data-rgd], [data-regen-showcase], .structured-explorer, [data-project-filter]")) continue;
      const wrapper = document.createElement("div");
      wrapper.className = "table-scroll";
      wrapper.setAttribute("tabindex", "0");
      table.parentNode.insertBefore(wrapper, table);
      wrapper.append(table);
    }
    const tables = [...document.querySelectorAll(".workflow-content .table-scroll > table")]
      .filter((table) => !table.closest("[data-project-filter]") && table.tHead?.rows.length && table.tBodies.length);
    if (tables.length) {
      const phone = window.matchMedia?.("(max-width: 34rem)");
      const printMedia = window.matchMedia?.("print");
      const number = /^[+\-−–]?\d[\d.,\u00a0\u202f ]*(?:\s?(?:%|[kMG]i?B|B|ms|s|×))?$/u;
      for (const table of tables) {
        const heads = [...table.tHead.rows[0].cells];
        const rows = [...table.tBodies].flatMap((body) => [...body.rows]);
        table.setAttribute("role", "table");
        for (const group of [table.tHead, ...table.tBodies]) group.setAttribute("role", "rowgroup");
        for (const row of table.rows) row.setAttribute("role", "row");
        for (const head of heads) head.setAttribute("role", "columnheader");
        heads.forEach((head, column) => {
          const cells = rows.map((row) => row.cells[column]).filter(Boolean);
          const label = head.textContent.trim();
          for (const cell of cells) {
            cell.dataset.label = label;
            cell.setAttribute("role", cell.tagName === "TH" ? "rowheader" : "cell");
            for (const code of cell.querySelectorAll("code")) {
              if (code.textContent.length <= 24) code.dataset.whole = "";
            }
          }
          if (cells.length > 1 && cells.every((cell) => number.test(cell.textContent.trim()))) {
            for (const cell of [head, ...cells]) cell.dataset.numeric = "";
          }
        });
      }
      const balanced = (head) => {
        const walker = document.createTreeWalker(head, NodeFilter.SHOW_TEXT);
        const range = document.createRange();
        const words = [];
        for (let node = walker.nextNode(); node; node = walker.nextNode()) {
          for (const match of node.data.matchAll(/\S+/gu)) {
            range.setStart(node, match.index);
            range.setEnd(node, match.index + match[0].length);
            words.push(range.getBoundingClientRect().width);
          }
        }
        if (words.length < 3) return 0;
        const style = getComputedStyle(head);
        const space = parseFloat(style.fontSize) * 0.26;
        const run = (list) => list.reduce((sum, width) => sum + width, 0) + space * (list.length - 1);
        let best = Infinity;
        for (let cut = 1; cut < words.length; cut += 1) {
          best = Math.min(best, Math.max(run(words.slice(0, cut)), run(words.slice(cut))));
        }
        return Math.ceil(best + parseFloat(style.paddingLeft) + parseFloat(style.paddingRight)) + 2;
      };
      let fitted = 0;
      const fitTables = () => {
        if (printMedia?.matches) return;
        fitted = window.innerWidth;
        const heads = tables.flatMap((table) => [...table.tHead.rows[0].cells]);
        for (const table of tables) {
          table.removeAttribute("data-layout");
          table.removeAttribute("data-key-column");
        }
        for (const head of heads) head.style.removeProperty("min-inline-size");
        const widths = heads.map(balanced);
        heads.forEach((head, index) => {
          if (widths[index]) head.style.minInlineSize = `${Math.min(widths[index], 240)}px`;
        });
        const crowded = tables.map((table) => table.parentElement.scrollWidth > table.parentElement.clientWidth + 1);
        tables.forEach((table, index) => {
          if (phone?.matches && crowded[index]) table.dataset.layout = "rows";
          else if (!crowded[index]) table.dataset.keyColumn = "";
        });
        const loose = tables.map((table) => {
          if (!table.hasAttribute("data-key-column")) return false;
          const frame = table.parentElement;
          const key = table.rows[0].cells[0].getBoundingClientRect().width;
          return frame.scrollWidth > frame.clientWidth + 1 || key > Math.min(frame.clientWidth * 0.4, 304);
        });
        tables.forEach((table, index) => {
          if (loose[index]) table.removeAttribute("data-key-column");
        });
      };
      fitTables();
      document.fonts?.ready.then(fitTables);
      window.addEventListener("resize", () => {
        if (window.innerWidth !== fitted) requestAnimationFrame(fitTables);
      });
    }

    const blocks = [...document.querySelectorAll(".workflow-content pre")].filter(
      (pre) => !pre.closest("[data-rge-exploration], [data-rgd], [data-regen-showcase], .structured-explorer") && pre.querySelector(":scope > code"),
    );
    if (blocks.length) {
      const writeClipboard = async (value) => {
        try {
          await navigator.clipboard.writeText(value);
          return true;
        } catch {}
        const area = document.createElement("textarea");
        area.value = value;
        area.setAttribute("readonly", "");
        area.style.cssText = "position:fixed;inset:0 auto auto 0;opacity:0";
        document.body.append(area);
        area.select();
        let copied = false;
        try {
          copied = document.execCommand("copy");
        } catch {}
        area.remove();
        return copied;
      };
      const bands = (pre, code) => {
        const origin = pre.getBoundingClientRect().top + pre.clientTop;
        const lead = parseFloat(getComputedStyle(pre).lineHeight) || 24;
        const walker = document.createTreeWalker(code, NodeFilter.SHOW_TEXT);
        const range = document.createRange();
        const result = [];
        let start = null;
        let last = null;
        const close = (node, offset) => {
          range.setStart(start[0], start[1]);
          range.setEnd(node, offset);
          const boxes = [...range.getClientRects()].filter((box) => box.height);
          if (!boxes.length) {
            result.push(null);
          } else {
            const top = Math.min(...boxes.map((box) => box.top));
            const bottom = Math.max(...boxes.map((box) => box.bottom));
            const pad = Math.max(0, (lead - (boxes[0].bottom - boxes[0].top)) / 2);
            result.push([top - pad - origin, bottom + pad - origin]);
          }
        };
        for (let node = walker.nextNode(); node; node = walker.nextNode()) {
          let from = 0;
          if (!start) start = [node, 0];
          for (let at = node.data.indexOf("\n"); at >= 0; at = node.data.indexOf("\n", from)) {
            close(node, Math.min(at + 1, node.data.length));
            from = at + 1;
            start = [node, from];
          }
          last = node;
        }
        if (start && last && (start[0] !== last || start[1] < last.data.length)) close(last, last.data.length);
        return result;
      };
      const controls = new Map();
      let active = null;
      document.addEventListener(
        "click",
        (event) => {
          if (active && !active.pre.contains(event.target)) active.clear();
        },
        true,
      );
      blocks.forEach((pre, index) => {
        const code = pre.querySelector(":scope > code");
        if (!pre.id) pre.id = `code-${index + 1}`;
        const tools = document.createElement("span");
        tools.className = "code-tools";
        const state = document.createElement("span");
        state.dataset.codeState = "";
        state.setAttribute("role", "status");
        const syntax = document.createElement("span");
        syntax.textContent = code.dataset.syntax || (code.className.match(/(?:^|\s)language-([\w+#.-]+)/u) || [])[1] || "";
        const copy = document.createElement("button");
        copy.type = "button";
        copy.textContent = "Copy";
        tools.append(state, syntax, copy);
        pre.append(tools);
        pre.dataset.codeTools = "";
        const clone = code.cloneNode(true);
        const prompts = clone.querySelectorAll(".tk-prompt");
        prompts.forEach((node) => node.replaceWith("\u0001"));
        if (prompts.length) {
          clone.querySelectorAll(".tk-out").forEach((node) =>
            node.replaceWith(
              node.textContent
                .split("\n")
                .map(() => "\u0002")
                .join("\n"),
            ),
          );
        }
        const lines = clone.textContent.replace(/\n$/u, "").split("\n");
        if (lines.length > 1) copy.setAttribute("aria-keyshortcuts", "ArrowUp ArrowDown Escape");
        const clean = (value) => (value.startsWith("\u0001") ? value.slice(1).trimStart() : value).replace(/[\u0001\u0002]/gu, "");
        const whole = lines.filter((value) => !/^[\u0002\s]*\u0002[\u0002\s]*$/u.test(value)).map(clean).join("\n");
        const language = syntax.textContent.toLowerCase();
        const posix = ["sh", "shell", "bash", "zsh", "console"].includes(language);
        const escape = posix ? "\\" : ["powershell", "pwsh", "ps1"].includes(language) ? "`" : ["cmd", "bat"].includes(language) ? "^" : "";
        const joins = lines.map((line) => {
          let end = line.length;
          while (end && line[end - 1] === escape) end -= 1;
          return (line.length - end) % 2 === 1;
        });
        if (posix) {
          const prefix = document.createRange();
          prefix.selectNodeContents(code);
          for (const token of code.querySelectorAll(".tk-op")) {
            if (!/^\d*<<(?!<)/u.test(token.textContent)) continue;
            prefix.setEndBefore(token);
            const before = prefix.toString();
            const first = before.split("\n").length - 1;
            const tail = code.textContent.slice(before.length);
            const doc = /^\d*<<(-?)[ \t]*(?:'([^'\n]+)'|"([^"\n]+)"|\\?([^\s;&|<>()]+))/u.exec(tail);
            if (!doc) continue;
            const delimiter = doc[2] ?? doc[3] ?? doc[4];
            const last = lines.findIndex((line, i) => i > first && (doc[1] ? line.replace(/^\t+/u, "") : line) === delimiter);
            if (last > first) joins.fill(true, first, last);
          }
        }
        const selection = (line) => {
          if (line < 0 || line >= lines.length) return null;
          let first = line;
          let last = line;
          while (first && joins[first - 1]) first -= 1;
          while (last + 1 < lines.length && joins[last]) last += 1;
          return { line, first, last };
        };
        let marked = null;
        let timer = 0;
        let revision = 0;
        const paint = () => {
          if (!marked) {
            pre.style.removeProperty("--mark-top");
            pre.style.removeProperty("--mark-size");
            return;
          }
          const all = bands(pre, code);
          const top = all[marked.first]?.[0];
          const bottom = all[marked.last]?.[1];
          if (top != null && bottom != null) {
            pre.style.setProperty("--mark-top", `${top}px`);
            pre.style.setProperty("--mark-size", `${bottom - top}px`);
          }
        };
        const label = () => (!marked ? "Copy" : marked.first === marked.last ? "Copy line" : "Copy command");
        const settle = () => {
          delete state.dataset.error;
          if (marked) pre.dataset.codeMark = "linked";
          else delete pre.dataset.codeMark;
          paint();
          copy.textContent = label();
          state.textContent = !marked ? "" : marked.first === marked.last ? `Line ${marked.first + 1}` : `Lines ${marked.first + 1} to ${marked.last + 1}`;
        };
        const mark = (line) => {
          clearTimeout(timer);
          revision += 1;
          marked = line == null ? null : selection(line);
          active = marked ? control : null;
          settle();
        };
        const clear = () => {
          if (location.hash.startsWith(`#${pre.id}-L`)) history.replaceState(null, "", location.pathname + location.search);
          mark(null);
        };
        const select = (line) => {
          mark(line);
          history.replaceState(null, "", `#${pre.id}-L${line + 1}`);
        };
        copy.addEventListener("click", async () => {
          clearTimeout(timer);
          const request = (revision += 1);
          const copied = await writeClipboard(marked ? lines.slice(marked.first, marked.last + 1).map(clean).join("\n") : whole);
          if (request !== revision) return;
          if (!copied) {
            state.dataset.error = "";
            state.textContent = "Copy failed: select the text instead";
            return;
          }
          delete state.dataset.error;
          pre.dataset.codeMark = "copied";
          copy.textContent = "Copied";
          state.textContent = "Copied";
          timer = setTimeout(settle, 2200);
        });
        pre.addEventListener("click", (event) => {
          if (tools.contains(event.target) || !window.getSelection()?.isCollapsed) return;
          const all = bands(pre, code);
          if (all.length < 2) return;
          const y = event.clientY - pre.getBoundingClientRect().top - pre.clientTop;
          const line = all.findIndex((band) => band && y >= band[0] && y < band[1]);
          if (line < 0) return;
          copy.focus({ preventScroll: true });
          if (marked?.line === line) clear();
          else select(line);
        });
        const control = {
          pre,
          mark,
          clear,
          refresh: () => {
            if (marked) paint();
          },
        };
        controls.set(pre.id, control);
        pre.addEventListener("keydown", (event) => {
          if (event.key === "Escape" && marked) {
            clear();
          } else if (lines.length > 1 && ["ArrowDown", "ArrowUp"].includes(event.key)) {
            event.preventDefault();
            if (active && active !== control) active.clear();
            select(event.key === "ArrowDown" ? Math.min(lines.length - 1, (marked?.last ?? -1) + 1) : Math.max(0, (marked?.first ?? lines.length) - 1));
          }
        });
      });
      const followLineHash = () => {
        const link = /^#(.+)-L(\d+)$/u.exec(location.hash);
        const control = link && controls.get(link[1]);
        if (active && active !== control) active.clear();
        if (!control) return;
        for (let parent = control.pre.parentElement; parent; parent = parent.parentElement) {
          if (parent.tagName === "DETAILS") parent.open = true;
        }
        control.mark(Number(link[2]) - 1);
        control.pre.scrollIntoView({ block: "center" });
      };
      window.addEventListener("hashchange", followLineHash);
      followLineHash();
      let lastWidth = window.innerWidth;
      window.addEventListener("resize", () => {
        if (window.innerWidth === lastWidth) return;
        lastWidth = window.innerWidth;
        requestAnimationFrame(() => controls.forEach((control) => control.refresh()));
      });
    }
  }

  // The release artwork moves only while visible and allowed by the reader.
  // The overview also keeps its artwork and weave still on small screens.
  const artwork = Array.from(document.querySelectorAll("[data-doc-logo], [data-doc-logo-src]"));
  if (artwork.length > 0) {
    const reducedMotion = window.matchMedia?.("(prefers-reduced-motion: reduce)");
    const forcedColors = window.matchMedia?.("(forced-colors: active)");
    let pageHidden = document.visibilityState === "hidden";
    const figures = artwork.map((element) => {
      const weave = element.querySelector("svg.mineral-weave");
      return { element, offscreen: true, still: element.getAttribute("src"), weave: weave && window.CritxMineralWeave?.enhance(weave) };
    });
    const renderArtwork = () => {
      const available = !reducedMotion?.matches && !forcedColors?.matches && preferences.motion;
      for (const figure of figures) {
        const running = available && !figure.offscreen && !pageHidden;
        if (figure.still) {
          const src = running ? figure.element.dataset.docLogoSrc : figure.still;
          if (figure.element.getAttribute("src") !== src) figure.element.src = src;
          continue;
        }
        const allowed = available;
        figure.element.toggleAttribute("data-doc-enhanced", allowed);
        figure.element.toggleAttribute("data-motion-paused", !(allowed && running));
        figure.weave?.setRunning(allowed && running);
      }
    };
    window.addEventListener("pagehide", (event) => { if (!event.persisted) figures.forEach((figure) => figure.weave?.destroy()); });
    document.addEventListener("doc-reading-change", renderArtwork);
    for (const query of [reducedMotion, forcedColors, narrow]) query?.addEventListener?.("change", renderArtwork);
    document.addEventListener("visibilitychange", () => { pageHidden = document.visibilityState === "hidden"; renderArtwork(); });
    if ("IntersectionObserver" in window) {
      const observer = new IntersectionObserver((entries) => {
        for (const entry of entries) {
          const figure = figures.find((candidate) => candidate.element === entry.target);
          if (figure) figure.offscreen = !entry.isIntersecting;
        }
        renderArtwork();
      }, { threshold: [0, 0.01] });
      figures.forEach((figure) => observer.observe(figure.element));
    } else {
      figures.forEach((figure) => { figure.offscreen = false; });
    }
    renderArtwork();
  }

  // Keep inline diagrams passive to page wheel scrolling until explicitly engaged or full-screened.
  const releaseInlineDiagrams = () => {
    for (const view of document.querySelectorAll(".workflow-content .rgv-viewport[data-rg-engaged]")) {
      view.removeAttribute("data-rg-engaged");
      view.removeAttribute("data-rg-chain");
    }
  };
  const disarmInlineDirect = () => {
    for (const view of document.querySelectorAll(".workflow-content .rgv-viewport[data-rgv-direct]")) {
      if (!view.closest("[data-rg-full]")) view.removeAttribute("data-rgv-direct");
    }
  };
  disarmInlineDirect();
  addEventListener("DOMContentLoaded", disarmInlineDirect, { once: true });
  document.addEventListener("wheel", (event) => {
    const target = event.target?.nodeType === 1 ? event.target : event.target?.parentElement;
    if (!target || target.closest(".atlas-chain__drawer, .rgd-focus-cue, .rgd-more-body, .rgd-view-menu")) return;
    const slot = target.closest(".workflow-content :is(.rgd-slot, .rgd-book)");
    if (!slot || slot.closest("[data-rg-full], [data-rgx-room]")) return;
    const viewport = target.closest(".rgv-viewport") || slot.querySelector(".rgd-view:not([hidden]) .rgv-viewport");
    if (viewport?.hasAttribute("data-rg-engaged")) return;
    event.stopPropagation();
  }, { capture: true, passive: true });
  document.addEventListener("pointerdown", (event) => {
    const target = event.target?.nodeType === 1 ? event.target : event.target?.parentElement;
    if (!target?.closest(".rgv-viewport, .rgv-zoom")) releaseInlineDiagrams();
  }, { capture: true });
  document.addEventListener("focusout", (event) => {
    const workspace = event.target?.closest?.(".workflow-content .rgv-workspace");
    if (workspace && !workspace.contains(event.relatedTarget)) releaseInlineDiagrams();
  });
  document.addEventListener("keydown", (event) => {
    if (event.key === "Escape" && !event.defaultPrevented && !event.target?.closest?.("[data-rg-full]")) {
      releaseInlineDiagrams();
    }
  });
  if (location.hostname === "127.0.0.1" || location.hostname === "localhost") {
    const localAssurance = ["8245", "8246"].includes(location.port)
      ? `${location.protocol}//${location.hostname}:4328/assurance/`
      : "/assurance/";
    for (const chip of document.querySelectorAll("a[data-assurance-claim]")) {
      const claim = chip.getAttribute("data-assurance-claim");
      if (claim) chip.href = `${localAssurance}#argument-map-node-${claim}`;
    }
  }
})();

