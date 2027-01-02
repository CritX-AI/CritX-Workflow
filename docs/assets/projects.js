(() => {
  // All quotations and destinations are present in the static reading. Address
  // each step directly so browser history also works from a local file.
  const trail = document.querySelector('[data-source-trail]');
  if (trail) {
    const pages = [...trail.querySelectorAll('[data-trail-step]')];
    const links = [...trail.querySelectorAll('.source-trail__index a')];
    const compare = trail.querySelector('[data-trail-compare]');
    const show = (focus, index = links.findIndex(link => link.hash === location.hash)) => {
      const selected = Math.max(0, index);
      for (const [i, link] of links.entries()) {
        if (i === selected) link.setAttribute('aria-current', 'step');
        else link.removeAttribute('aria-current');
        pages[i].toggleAttribute('data-selected-step', i === selected);
      }
      if (focus && (index >= 0 || location.hash === `#${trail.id}`)) {
        const target = index >= 0 ? pages[index] : (trail.querySelector('h2') || pages[0]);
        if (target) {
          const heading = target.querySelector('h3') || target;
          if (!heading.hasAttribute('tabindex')) heading.tabIndex = -1;
          heading.focus({preventScroll: true});
          heading.scrollIntoView({block: 'nearest', behavior: 'instant'});
        }
      }
    };
    compare.addEventListener('click', () => {
      const all = trail.toggleAttribute('data-trail-all');
      compare.setAttribute('aria-pressed', String(all));
    });
    trail.addEventListener('regen:reveal-passage', event => {
      const step = event.target.closest('[data-trail-step]');
      if (step) show(false, pages.indexOf(step));
    });
    trail.addEventListener('click', event => {
      const link = event.target.closest('a');
      if (link?.hash === location.hash && links.some(item => item.hash === link.hash) &&
          !event.defaultPrevented && event.button === 0 && !event.ctrlKey && !event.metaKey && !event.shiftKey && !event.altKey) {
        event.preventDefault();
        show(true);
      }
    });
    addEventListener('hashchange', () => {
      if (location.hash === `#${trail.id}` || links.some(link => link.hash === location.hash)) show(true);
    });
    show(false);
    trail.setAttribute('data-trail-ready', '');
    compare.hidden = false;
  }

  // Each panel has a complete static reading. Only expose tabs after both
  // instruments have a reading, including when restoring a local file.
  const bench = document.querySelector('[data-workbench]');
  if (bench) {
    const tabs = [...bench.querySelectorAll('[role=tab]')];
    const panels = [...bench.querySelectorAll('[data-trial-panel]')];
    const [model, evidence] = panels;
    const select = index => {
      tabs.forEach((tab, i) => {
        tab.tabIndex = i === index ? 0 : -1;
        tab.setAttribute('aria-selected', String(i === index));
        panels[i].toggleAttribute('data-active', i === index);
      });
    };
    tabs.forEach((tab, i) => {
      panels[i].setAttribute('role', 'tabpanel');
      panels[i].setAttribute('aria-labelledby', tab.id);
      tab.addEventListener('click', () => select(i));
      tab.addEventListener('keydown', event => {
        const last = tabs.length - 1;
        const next = {ArrowLeft: i ? i - 1 : last, ArrowRight: i === last ? 0 : i + 1,
          Home: 0, End: last}[event.key];
        if (!Number.isInteger(next)) return;
        event.preventDefault();
        select(next);
        tabs[next].focus({preventScroll: true});
      });
    });
    bench.addEventListener('regen:reveal-passage', event => {
      const index = panels.indexOf(event.target.closest('[data-trial-panel]'));
      if (index < 0) return;
      select(index);
      if (event.target.matches('h3.trial-static')) event.detail.target = tabs[index];
    });

    const input = model.querySelector('#trial');
    const threshold = Number(model.dataset.threshold);
    const output = model.querySelector('output');
    const reading = model.querySelector('[data-reading]');
    const plot = model.querySelector('svg');
    const result = evidence.querySelector('output');
    const record = evidence.querySelector('select');
    if (input) {
      input.min = input.dataset.min;
      input.max = input.dataset.max;
      input.value = input.dataset.start;
    }
    const point = (value, min) => {
      const x = 16 + 288 * (value - min) / (Number(input.max) - min);
      plot.querySelector('[data-sample]').setAttribute('transform', `translate(${x} 0)`);
    };
    const markCheck = name => {
      for (const group of evidence.querySelectorAll('svg [data-check]')) {
        group.toggleAttribute('data-active', group.dataset.check === name);
      }
    };
    const followRecord = update => {
      const change = () => update(record.selectedOptions[0]);
      record.addEventListener('change', change);
      change();
    };

    if (bench.dataset.workbench === 'isolette') {
      const alarm = (temperature, previous, patched) =>
        temperature > threshold || (temperature === threshold && patched && previous);
      const state = on => on ? 'On' : 'Off';
      const compare = () => {
        const temperature = input.valueAsNumber;
        const previous = model.querySelector('[value=on]').checked;
        reading.textContent = `${temperature} °C`;
        point(temperature, 35);
        const before = alarm(temperature, previous, false);
        const after = alarm(temperature, previous, true);
        for (const [selector, on] of [['[data-before]', before], ['[data-after]', after]]) {
          const group = plot.querySelector(selector);
          group.toggleAttribute('data-active', on);
          group.querySelector('text').textContent = state(on);
        }
        output.value = before !== after
          ? 'Unpatched Off, patched On. The original clears the alarm one degree too soon.'
          : `Both ${state(after)}. ${temperature === threshold ? 'An inactive alarm stays off at the limit.' :
            after ? 'The reading exceeds the upper limit.' : 'The reading is strictly inside the band.'}`;
      };
      model.addEventListener('input', compare);
      compare();

      const steps = [...evidence.querySelectorAll('[data-step]')];
      const points = evidence.querySelectorAll('[data-point]');
      let before = false, after = false;
      const readings = steps.map((button, index) => {
        const temperature = Number(button.dataset.sample);
        before = alarm(temperature, before, false);
        after = alarm(temperature, after, true);
        const marker = points[index].querySelector('circle');
        marker.setAttribute('cx', points[index].querySelector('text').getAttribute('x'));
        marker.setAttribute('cy', 56 - (temperature - threshold) * 37);
        return `${temperature} °C. Unpatched ${state(before)}, patched ${state(after)}. ` + [
          'Start inside the band.', 'Both monitors detect the excursion.',
          'Only the patch retains the alarm.', 'The patched alarm now clears.',
        ][index];
      });
      const stepTo = index => {
        steps.forEach((step, i) => {
          step.setAttribute('aria-pressed', String(index === i));
          points[i].toggleAttribute('data-active', index === i);
        });
        result.value = readings[index];
      };
      steps.forEach((step, index) => step.addEventListener('click', () => stepTo(index)));
      stepTo(2);
    }

    if (bench.dataset.workbench === 'cfs-monitor') {
      const packet = model.querySelector('#packet');
      const compare = () => {
        const seconds = input.valueAsNumber;
        const [from, to] = packet.value.split(',').map(Number);
        const difference = to - from;
        const increment = (65536 + difference) % 65536;
        const freshness = seconds > threshold ? 'Stale' : 'Fresh';
        reading.textContent = `${seconds} s`;
        point(seconds, 0);
        plot.querySelector('[data-age]').textContent = freshness;
        plot.querySelector('[data-from]').textContent = from.toLocaleString('en-US');
        plot.querySelector('[data-to]').textContent = to;
        plot.querySelector('[data-delta]').textContent = `+${increment}`;
        plot.querySelector('[data-arc]').setAttribute('stroke-dasharray', `${increment} 4`);
        output.value = `${freshness} at ${seconds} s. Modular step +${increment}. ` + (difference < 0
          ? `Naive u32 subtraction wraps to ${(difference >>> 0).toLocaleString('en-US')}.`
          : 'Both subtractions agree.');
      };
      model.addEventListener('input', compare);
      compare();
      evidence.querySelectorAll('g[data-check] circle').forEach((dot, i) => dot.setAttribute('cx', 16 + 18 * i));
      followRecord(option => {
        const {key, statement} = option.dataset;
        markCheck(key || option.value);
        result.value = statement ? `${key} is stubbed on the host. ${statement}` : {
          clang: '15 host tests passed with address and undefined behavior sanitizers.',
          cbmc: '13 properties passed for one monitor decision, including counter wrap. The bus loop was outside the harness.',
          cppcheck: 'Static analysis reported six locations for review.',
        }[option.value];
      });
    }

    if (bench.dataset.workbench === 'fprime-health') {
      const run = model.querySelector('[data-run]');
      const reply = model.querySelector('[data-reply]');
      const show = count => {
        // Zero is reachable only by dispatching a matching reply. Resume
        // the outstanding range as soon as the next ping is sent.
        input.min = count ? input.dataset.min : '0';
        input.value = count;
        reading.textContent = count || '0 (ready)';
        input.setAttribute('aria-valuetext', count ? String(count) : 'Ready, no outstanding ping');
        for (const group of plot.querySelectorAll('[data-cycle]')) {
          group.toggleAttribute('data-active', Number(group.dataset.cycle) === Math.min(count, 4));
        }
        run.disabled = count === Number(input.max);
        reply.disabled = !count;
        output.value = !count ? 'Matching reply. Count and key cleared. The next Run() sends a new ping.'
          : count === threshold ? 'Count 3. At equality, emit the fatal event first.'
          : count > threshold ? `Count ${count}. Past the equality check. This does not predict recovery.`
          : count === 2 ? 'Count 2. Emit a warning and update telemetry. The ping remains outstanding.'
          : 'Count 1. The ping is outstanding and neither threshold matches.';
      };
      input.addEventListener('input', () => show(input.valueAsNumber));
      run.addEventListener('click', () => {
        show(input.valueAsNumber + 1);
        if (run.disabled) reply.focus({preventScroll: true});
      });
      reply.addEventListener('click', () => {
        show(0);
        if (reply.disabled) run.focus({preventScroll: true});
      });
      show(input.valueAsNumber);
      followRecord(option => {
        markCheck(option.value);
        result.value = option.value === 'component'
          ? 'At count 2 the warning branch emits the event before the count advances to 3.'
          : 'Line 181 returns before the cycle-count and warning assertions. The test can pass without observing the event.';
      });
    }

    if (bench.dataset.workbench === 'score-delivery') {
      const written = model.querySelector('#written-zero');
      const load = model.querySelector('#load-default');
      const compare = () => {
        const value = written.checked ? 0 : load.checked ? 42 : null;
        plot.querySelector('[data-supplier]').textContent = written.checked ? 'Written 0' : 'Default 42';
        plot.querySelector('[data-policy] text').textContent = load.checked ? 'Load 42' : 'kIgnored';
        plot.querySelector('[data-policy]').toggleAttribute('data-active', !load.checked);
        plot.querySelector('[data-result] text').textContent = value ?? 'None';
        plot.querySelector('[data-result]').toggleAttribute('data-active', value !== null);
        output.value = written.checked ? 'Result: 0. The written value takes priority.'
          : load.checked ? 'Result: 42. The key is missing and the default is available.'
          : 'Result: no value. The receiver skipped the supplier’s default at open.';
      };
      model.addEventListener('change', compare);
      compare();
      followRecord(option => {
        const {key, check, target, criterion, outcome, reason} = option.dataset;
        markCheck(check);
        evidence.querySelector('[data-fault]').textContent = target;
        const detail = {
          'wrong-baseline': 'The delivery replaced the baseline.',
          'incomplete-transfer': 'The receipt is missing. Packet closure fails.',
          'changed-unit': 'Equal lengths conceal a changed ReqIF digest.',
          'stale-acceptance': 'The declaration still names the baseline.',
          'active-payload': 'The reader treats the script as inert bytes.',
        }[key];
        result.value = `${detail} ${check === 'bytes' ? 'Bytes' : 'Packet'} / ${criterion} — ${outcome} (${reason}).`;
      });
    }
    select(0);
    bench.dataset.trialReady = '';
    bench.querySelector('[role=tablist]').hidden = false;
  }

  // ReGen owns selection, camera and diagram history. The project owns
  // the linked articles and the optional trace of a single conversion inside one unified workbench.
  const section = document.querySelector('[data-atlas-chain]');
  const book = section?.querySelector('[data-rgd]');
  if (!book) return;
  const detailOf = id => {
    const article = document.getElementById(id);
    return article?.matches('[data-chain-detail]') && section.contains(article) ? article : null;
  };
  const subject = ({node, edge}) => node ? detailOf(`chain-file-${node}`) : edge && detailOf(`chain-step-${edge}`);
  const records = section.querySelector('.atlas-chain__records');
  const detailsContainer = section.querySelector('.atlas-chain__details');
  const releaseEngagement = () => {
    for (const view of section.querySelectorAll('.rgv-viewport[data-rg-engaged]')) {
      view.removeAttribute('data-rg-engaged');
      view.removeAttribute('data-rg-chain');
    }
  };
  const disarmInlineDirect = () => {
    for (const view of section.querySelectorAll('.rgv-viewport[data-rgv-direct]')) {
      if (!view.closest('[data-rg-full]')) view.removeAttribute('data-rgv-direct');
    }
  };
  // Never hijack vertical page wheel scrolling over an unengaged inline diagram canvas.
  section.addEventListener('wheel', event => {
    const target = event.target?.nodeType === 1 ? event.target : event.target?.parentElement;
    if (!target) return;
    if (target.closest('.atlas-chain__drawer, .rgd-focus-cue, .rgd-more-body, .rgd-view-menu')) return;
    const slot = target.closest('.rgd-slot, .rgd-book');
    if (!slot || slot.closest('[data-rg-full], [data-rgx-room]')) return;
    const viewport = target.closest('.rgv-viewport') || slot.querySelector('.rgd-view:not([hidden]) .rgv-viewport');
    if (viewport?.hasAttribute('data-rg-engaged')) return;
    event.stopPropagation();
  }, {capture: true, passive: true});
  document.addEventListener('pointerdown', event => {
    const target = event.target?.nodeType === 1 ? event.target : event.target?.parentElement;
    if (!target?.closest('.rgv-viewport, .rgv-zoom')) releaseEngagement();
  }, {capture: true});
  section.addEventListener('focusout', event => {
    const workspace = event.target?.closest?.('.rgv-workspace');
    if (workspace && !workspace.contains(event.relatedTarget)) releaseEngagement();
  });
  const keepWorkbenchInView = () => {
    const box = section.getBoundingClientRect();
    const toc = document.querySelector('.doc-toc');
    const tocBox = toc && getComputedStyle(toc).position === 'sticky' ? toc.getBoundingClientRect() : null;
    const stickyTop = tocBox && tocBox.bottom > 0 && tocBox.top <= 4 ? tocBox.bottom : 0;
    if (box.top < stickyTop || box.bottom > innerHeight) {
      section.scrollIntoView({block: 'nearest', behavior: 'instant'});
    }
  };
  const drawingSelector = article => {
    const file = article.dataset.kind === 'file';
    const id = CSS.escape(article.id.slice(file ? 'chain-file-'.length : 'chain-step-'.length));
    return file ? `[data-node="${id}"]` : `:is([data-edge="${id}"], [data-edge-label="${id}"])`;
  };
  const syncCanvasHighlight = article => {
    const view = book.querySelector('.rgd-view:not([hidden])');
    if (!view || !article) return;
    const selector = drawingSelector(article);
    if (view.querySelector(`svg ${selector}[data-selected]`)) return;
    view.querySelectorAll('svg [data-selected], svg [data-near-focus], svg [data-relation-focus]').forEach(el => {
      el.removeAttribute('data-selected');
      el.removeAttribute('data-near-focus');
      el.removeAttribute('data-relation-focus');
    });
    view.querySelectorAll(`svg ${selector}`).forEach(el => el.setAttribute('data-selected', ''));
  };
  const show = article => {
    if (article?.hasAttribute('data-chain-current')) return;
    const wasOpen = section.hasAttribute('data-chain-open');
    section.querySelector('[data-chain-current]')?.removeAttribute('data-chain-current');
    records.querySelector('[aria-current]')?.removeAttribute('aria-current');
    if (!article) {
      section.removeAttribute('data-chain-open');
      if (wasOpen) requestAnimationFrame(() => dispatchEvent(new Event('resize')));
      return;
    }
    section.setAttribute('data-chain-open', '');
    releaseEngagement();
    article.setAttribute('data-chain-current', '');
    if (detailsContainer) detailsContainer.scrollTop = 0;
    article.scrollTop = 0;
    const link = records.querySelector(`a[href="#${article.id}"]`);
    if (link) {
      link.setAttribute('aria-current', 'location');
      records.scrollLeft = link.offsetLeft - (records.clientWidth - link.offsetWidth) / 2;
    }
    syncCanvasHighlight(article);
    if (!wasOpen) requestAnimationFrame(() => dispatchEvent(new Event('resize')));
  };
  document.addEventListener('regen:reveal-passage', event => {
    const detail = event.target.closest('[data-chain-detail]');
    if (detail || section.hasAttribute('data-chain-open')) show(detail);
  });
  // The drawer is a sibling of the fullscreen canvas. Only that mode needs
  // a second set of controls. Reuse the record icons and exact download.
  const cue = document.createElement('section');
  cue.className = 'rgd-focus-cue atlas-chain__selection';
  cue.setAttribute('aria-label', 'Selected record');
  const close = section.querySelector('[data-chain-close]');
  const dismiss = close.cloneNode(true);
  dismiss.removeAttribute('data-chain-close');
  dismiss.setAttribute('aria-label', 'Close');
  dismiss.title = 'Close';
  dismiss.addEventListener('click', () => {
    cue.hidden = true;
    focusDrawing();
  });
  const offer = article => {
    cue.hidden = !article;
    if (!article) return;
    const link = records.querySelector(`a[href="#${article.id}"]`).cloneNode(true);
    link.removeAttribute('aria-current');
    link.lastChild.textContent = article.dataset.kind === 'file' ? 'File details' : 'Conversion details';
    const download = article.querySelector('a[download]').cloneNode(true);
    download.lastChild.textContent = 'Download';
    cue.replaceChildren(link, download, dismiss);
    book.querySelector('.rgd-view:not([hidden]) .rgv-workspace')?.append(cue);
  };
  book.addEventListener('rg-full-resize', event => {
    offer(event.target.hasAttribute('data-rg-full') && section.querySelector('[data-chain-current]'));
  }, {capture: true});
  const select = event => {
    const article = subject(event.detail);
    const inspect = event.type === 'regen:diagram-detail';
    if (inspect && article) event.preventDefault();
    if (book.querySelector('[data-rg-full]')) {
      offer(article);
      return;
    }
    // ReGen saves the camera and its own fragment after dispatch. Replace
    // just that address. History restoration can also emit a selection,
    // but an article, search or coverage address belongs to its own route.
    queueMicrotask(() => {
      if (!inspect && !location.hash.startsWith('#doc-chain-')) return;
      if (article) history.replaceState(history.state, '', '#' + article.id);
      show(article);
      if (inspect) article?.querySelector('h3').focus({preventScroll: true});
    });
  };
  book.addEventListener('regen:diagram-select', select);
  book.addEventListener('regen:diagram-detail', select);
  const navigate = hash => {
    if (hash !== location.hash) history.pushState(history.state, '', hash);
    route(false);
  };
  close.addEventListener('click', () => navigate('#chain'));
  section.addEventListener('click', event => {
    const link = event.target.closest('a[href^="#chain"]');
    if (link && !event.defaultPrevented && event.button === 0 &&
        !event.ctrlKey && !event.metaKey && !event.altKey && !event.shiftKey) {
      event.preventDefault();
      return navigate(link.hash);
    }
    const button = event.target.closest('[data-chain-explore]');
    if (button) navigate(`#${button.closest('[data-chain-detail]').id}/coverage`);
  });
  const escapeDrawer = event => {
    if (event.key !== 'Escape' || event.defaultPrevented || !section.hasAttribute('data-chain-open') ||
        active || document.fullscreenElement ||
        document.querySelector('dialog[open], [aria-modal="true"], [data-rg-full]')) return;
    event.preventDefault();
    event.stopPropagation();
    close.click();
  };
  // ReGen handles open panels during capture. Handle the drawing before
  // the book clears its selection and replaces the fragment on Escape.
  for (const drawing of book.querySelectorAll('svg.rgd-svg')) drawing.addEventListener('keydown', escapeDrawer);
  section.addEventListener('keydown', event => {
    if (event.target.closest('[data-rg-full]')) return;
    if (event.key === 'Enter' && event.shiftKey && !event.ctrlKey && !event.metaKey && !event.altKey &&
        event.target.closest('svg a[data-node], svg a[data-rgd-select-id]')) {
      section.querySelector('[data-chain-current] h3')?.focus({preventScroll: true});
    }
    if (event.key === 'Escape' && !event.defaultPrevented) {
      if (section.hasAttribute('data-chain-open')) escapeDrawer(event);
      else releaseEngagement();
    }
  });
  // Opening the drawer can hide the focused SVG and leave Firefox on body.
  addEventListener('keydown', event => {
    if (event.target === document.body) escapeDrawer(event);
  });

  // One lazy file per trace. Its script works on file: URLs without a fetch.
  let active = null;
  const loaded = new Set();
  const coverageAddress = (id, part) => `#${id}/coverage${part ? '/' + encodeURIComponent(part) : ''}`;
  window.critxCoverage = (id, markup) => {
    const host = document.getElementById(id);
    if (host?.matches('[data-chain-scene]') && !loaded.has(host)) {
      host.insertAdjacentHTML('beforeend', markup);
      loaded.add(host);
    }
  };
  const explore = (id, part, button) => {
    const host = document.getElementById(button.dataset.chainExplore);
    const status = button.parentElement.querySelector('[role="status"]');
    if (button.hasAttribute('aria-busy')) return;
    const fail = () => {
      button.removeAttribute('aria-busy');
      status.textContent = 'The coverage view could not be loaded. Try Explore coverage again.';
      if (location.hash.split('/')[0] === `#${id}`) history.replaceState(history.state, '', `#${id}`);
    };
    if (!host) return fail();
    if (!loaded.has(host)) {
      button.setAttribute('aria-busy', 'true');
      status.textContent = 'Loading…';
      const script = document.createElement('script');
      script.src = host.dataset.chainScene;
      script.onload = () => {
        button.removeAttribute('aria-busy');
        status.textContent = '';
        // Back or a different step may have won while the file was loading.
        if (location.hash.split('/')[0] !== `#${id}`) return;
        if (loaded.has(host)) route();
        else fail();
      };
      script.onerror = fail;
      document.head.append(script);
      return;
    }
    window.regenExplorer?.mount(host);
    if (!host.rgxExplorer) return fail();
    active = {id, host, part: '', closing: false};
    const change = event => {
      active.part = event.detail.part;
      if (!active.closing) history.replaceState(history.state, '', coverageAddress(id, active.part));
    };
    host.addEventListener('rgx-change', change);
    host.addEventListener('rgx-close', () => {
      const navigating = active.closing;
      active = null;
      host.removeEventListener('rgx-change', change);
      host.rgxExplorer.unmount();
      if (navigating) {
        section.removeAttribute('data-chain-leaving');
        route();
        // ReGen restores the selection during traversal. A native full-screen
        // exit can finish later; only focus a still-current diagram address.
        const address = location.hash;
        if (address.startsWith('#doc-chain-') || address === `#${id}`) requestAnimationFrame(() => {
          if (location.hash === address) focusDrawing();
        });
        return;
      }
      history.replaceState(history.state, '', `#${id}`);
      keepWorkbenchInView();
      button.focus({preventScroll: true});
    }, {once: true});
    host.rgxExplorer.open(part);
    keepWorkbenchInView();
  };
  const focusDrawing = (scroll = false, article = null) => {
    const drawing = [...book.querySelectorAll('.rgd-view:not([hidden]) svg.rgd-svg')]
      .find(svg => svg.getClientRects().length);
    // Edge labels can be separate from the link around the connector.
    const selector = article ? drawingSelector(article) : '[data-selected]';
    const selected = drawing?.querySelector(`a${selector}, ${selector} a`) ||
      drawing?.querySelector(selector)?.closest('a');
    const active = drawing?.querySelector('a[tabindex="0"]');
    // The responsive drawing may have appeared before ReGen moved its tab stop.
    const anchor = selected?.getClientRects().length ? selected : active || drawing?.querySelector('a[data-node]');
    anchor?.focus({preventScroll: true});
    if (scroll) keepWorkbenchInView();
  };
  // A coverage view owns one history entry and changes its addressed part in place.
  const route = (scroll = true) => {
    const [id, view, encoded = '', extra] = location.hash.slice(1).split('/');
    const detail = detailOf(id);
    const coverage = detail && view === 'coverage' && detail.querySelector('[data-chain-explore]');
    if (active && (active.id !== id || !coverage)) {
      if (active.closing) return;
      active.closing = true;
      section.setAttribute('data-chain-leaving', '');
      return active.host.rgxExplorer.close(false);
    }
    if (!detail) {
      const previous = section.querySelector('[data-chain-current]');
      // The search passage selects its own drawer, even if it resolves before this route.
      if (!location.hash.startsWith('#find=')) show(null);
      if (id === 'chain') {
        focusDrawing(scroll, previous);
        // ReGen can move focus to another tab stop as the responsive drawing changes.
        requestAnimationFrame(() => requestAnimationFrame(() => {
          const focused = document.activeElement;
          const drawing = focused?.closest('#chain svg.rgd-svg');
          if (location.hash === '#chain' && (focused === document.body || drawing)) focusDrawing(false, previous);
        }));
      }
      return;
    }
    if (view !== undefined && !coverage) history.replaceState(history.state, '', `#${id}`);
    const full = book.querySelector('[data-rg-full]');
    if (full) {
      full.addEventListener('rg-full-resize', route, {once: true});
      full.querySelector('.rg-full-control').click();
      return;
    }
    let part = '';
    try { if (extra === undefined) part = decodeURIComponent(encoded); } catch { /* Show the overview. */ }
    if (active) {
      if (active.closing) return;
      active.host.rgxExplorer.open(part);
      const hash = coverageAddress(id, active.part);
      if (location.hash !== hash) history.replaceState(history.state, '', hash);
      return;
    }
    show(detail);
    if (scroll) keepWorkbenchInView();
    detail.querySelector('h3').focus({preventScroll: true});
    if (coverage) explore(id, part, coverage);
  };
  // Restore the canvas before ReGen measures it on Back or Forward.
  addEventListener('popstate', () => { if (active) route(); }, {capture: true});
  addEventListener('hashchange', event => {
    // Back from coverage can finish closing the explorer during popstate.
    // Its following hashchange must leave focus on the restored edge.
    const [from, view] = new URL(event.oldURL).hash.split('/');
    if (!active && view === 'coverage' && from === location.hash) return focusDrawing(true);
    route();
  }, {capture: true});
  addEventListener('DOMContentLoaded', () => {
    disarmInlineDirect();
    if (book.hasAttribute('data-rgd-mounted')) {
      section.dataset.chainReady = '';
      const slot = section.querySelector(':scope > .rgd-slot');
      const sides = section.querySelector(':scope > .atlas-chain__sides');
      if (slot && sides) slot.append(sides);
    }
    for (const button of section.querySelectorAll('[data-chain-explore]')) button.hidden = false;
    // Complete native fragment scrolling before focusing an addressed article.
    if (location.hash) addEventListener('load', () => requestAnimationFrame(route), {once: true});
  }, {once: true});
})();
