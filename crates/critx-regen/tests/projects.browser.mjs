// Build the offline manual with the locked renderer as in docs/README.md.
// ci/manual-browser.mjs runs these walks with playwright-core against that manual.
const ensure = (condition, message) => { if (!condition) throw new Error(message); };
const settled = page => page.evaluate(async () => {
  await document.fonts.ready;
  await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
});

async function appearance(page, theme) {
  await page.locator('[data-reading-controls] summary').click();
  await page.locator('[data-reading-theme]').selectOption(theme);
  await page.locator('[data-reading-controls] summary').click();
  await settled(page);
  ensure(await page.locator('html').getAttribute('data-theme') === theme, `Missing ${theme} theme`);
}

// Catalog owners can mount the same row under either documentation identity.
export async function exploreLinks(page, url, width) {
  await page.setViewportSize({width, height: 844});
  await page.goto(url);
  const panel = page.locator('details[data-structured-panel]').first();
  await panel.locator('summary').click();
  for (const theme of ['light', 'dark']) {
    await appearance(page, theme);
    const row = await panel.evaluate(details => {
      const links = details.querySelector('.structured-download');
      const [explore, open, download] = links.querySelectorAll('a');
      const left = node => node.getBoundingClientRect().left;
      return {
        label: links.textContent.trim(),
        inset: left(explore) - left(details),
        offset: left(explore) - left(details.querySelector('.structured-metadata p')),
        targets: explore.pathname.includes('/artifacts/explore/') && open.href === download.href &&
          download.hasAttribute('download'),
        fits: links.scrollWidth <= links.clientWidth && document.documentElement.scrollWidth <= innerWidth,
      };
    });
    ensure(row.label === 'Explore every field | Open exact source | Download exact source' &&
      row.inset >= 12 && Math.abs(row.offset) <= .5 && row.targets && row.fits,
    `${url} ${theme} ${width}: ${JSON.stringify(row)}`);
  }
}

async function trialInteractions(page, project, label) {
  const bench = page.locator('.project-trial');
  const tabs = bench.getByRole('tab');
  const output = bench.locator('[role=tabpanel]:visible output');
  const slider = bench.locator('#trial');
  const geometry = () => bench.evaluate(root => {
    const controls = root.querySelectorAll('[role=tablist], button, select, input');
    return [root, ...controls].flatMap(element => {
      const box = element.getBoundingClientRect();
      // BiDi can scroll to a control before sending an input event.
      return [box.x + scrollX, box.y + scrollY, box.width, box.height];
    });
  });
  const start = await geometry();
  let shift = 0;
  const check = async text => {
    const actual = await output.innerText();
    ensure(actual.includes(text), `${label}: expected "${text}" in "${actual}"`);
    const now = await geometry();
    shift = Math.max(shift, ...now.map((value, i) => Math.abs(value - start[i])));
    ensure(shift <= .5, `${label}: exercise or control moved ${shift}px at "${actual}"`);
  };
  const turn = async (key, index) => {
    await bench.locator('[role=tab][aria-selected=true]').press(key);
    const active = tabs.nth(index);
    const panel = bench.locator('[role=tabpanel]:visible');
    ensure(await active.evaluate(node => node === document.activeElement && node.tabIndex === 0 &&
      getComputedStyle(node).fontWeight === '500') &&
      await active.getAttribute('aria-controls') === await panel.getAttribute('id') &&
      await panel.getAttribute('aria-labelledby') === await active.getAttribute('id'),
    `${label}: incorrect focus or panel after ${key}`);
    await check('');
  };
  ensure(await tabs.count() === 2 && await bench.locator('.trial-plot').count() === 2,
    `${label}: incomplete exercise`);
  if (project === 'isolette') {
    await slider.press('ArrowLeft');
    await check('Unpatched Off, patched On');
    await bench.getByRole('radio', {name: 'Off'}).press('Space');
    await check('Both Off');
    await slider.press('End');
    await check('Both On');
  } else if (project === 'cfs-monitor') {
    await check('Stale at 6 s. Modular step +4');
    await slider.press('ArrowLeft');
    await check('Fresh at 5 s');
    for (const [value, step] of [['100,101', '+1'], ['100,100', '+0'], ['65534,2', '4,294,901,764']]) {
      await bench.locator('#packet').selectOption(value);
      await check(step);
    }
  } else if (project === 'fprime-health') {
    const run = bench.locator('[data-run]');
    const reply = bench.locator('[data-reply]');
    await check('warning');
    await run.press('Enter');
    await check('emit the fatal event first');
    await slider.press('ArrowRight');
    await check('Past the equality check');
    await slider.press('End');
    await slider.press('ArrowLeft');
    await check('Count 11.');
    await run.press('Enter');
    await check('Count 12.');
    ensure(await run.isDisabled() && await reply.evaluate(node => node === document.activeElement),
      `${label}: Step Run() did not move focus to PingReturn at the limit`);
    await page.keyboard.press('Enter');
    await check('cleared');
    ensure(await slider.inputValue() === '0', 'The reply did not clear the outstanding count');
    ensure(await reply.isDisabled() && await run.evaluate(node => node === document.activeElement),
      `${label}: PingReturn did not return focus to Step Run()`);
    await page.keyboard.press('Enter');
    await check('Count 1');
  } else {
    await check('Result: 42.');
    for (const [id, text] of [['load-default', 'no value'], ['written-zero', 'Result: 0.'], ['load-default', 'Result: 0.']]) {
      await bench.locator('#' + id).press('Space');
      await check(text);
    }
  }
  if (project !== 'score-delivery') {
    for (const key of ['Home', 'End']) {
      await slider.press(key);
      await check('');
    }
  }
  await turn('ArrowRight', 1);
  if (project === 'isolette') {
    for (const [index, text] of ['38 °C', '40 °C', 'Unpatched Off, patched On', 'alarm now clears'].entries()) {
      await bench.locator('[data-step]').nth(index).press('Enter');
      await check(text);
    }
  } else {
    const readings = {
      'cfs-monitor': ['15 host tests', '13 properties', 'six locations', ...Array(17).fill('is stubbed on the host.')],
      'fprime-health': ['warning branch', 'Line 181'],
      'score-delivery': ['baseline', 'missing', 'ReqIF', 'attestation-binding', 'inert bytes'],
    }[project];
    const record = bench.locator('#record');
    ensure(await record.locator('option').count() === readings.length, `${label}: missing records`);
    for (const [index, text] of readings.entries()) {
      await record.selectOption({index});
      await check(text);
    }
  }
  await turn('ArrowLeft', 0);
  await turn('End', 1);
  await turn('Home', 0);
  return shift;
}

async function guideMatch(page, url, query, label) {
  const hash = new URLSearchParams(query);
  await page.goto(`${url}#${hash}`);
  await page.waitForFunction(find => document.querySelector('#guide-search').value === find, query.find);
  const match = await page.evaluate(() => {
    const selection = getSelection();
    const range = CSS.highlights ? CSS.highlights.get('guide-match')?.values().next().value :
      selection.rangeCount ? selection.getRangeAt(0) : null;
    if (!document.querySelector('#search-results').hidden || !range?.getClientRects().length) return null;
    const owner = range.startContainer.parentElement;
    if (getComputedStyle(owner).visibility !== 'visible') return null;
    return {
      text: range.toString().replace(/\s+/gu, ' ').trim(),
      tab: owner.closest('button[role=tab][aria-selected=true]')?.id,
    };
  });
  ensure(match?.text === query.find, `${label}: no visible guide match for #${hash}`);
  return match.tab;
}

// The regular manual walk calls this at both reading widths. Check both
// identities with the same interaction and geometry assertions.
export async function projectPresentation(page, url, viewport) {
  await page.setViewportSize(viewport);
  const project = url.split('/').at(-2);
  const integration = ['isolette', 'cfs-monitor', 'fprime-health', 'score-delivery'].includes(project);
  for (const theme of ['light', 'dark']) {
    await page.goto(url);
    await appearance(page, theme);
    const label = `${project} ${viewport.width} ${theme}`;
    const padding = await page.locator('#doc-chain-view-steps-0').evaluate(view => {
      const slot = view.closest('.rgd-slot').getBoundingClientRect();
      const minimum = parseFloat(getComputedStyle(document.documentElement).fontSize) * (innerWidth <= 700 ? .75 : 1);
      const offsets = ['h2', 'p'].flatMap(tag => {
        const child = view.querySelector(':scope > ' + tag);
        const style = getComputedStyle(child);
        const box = child.getBoundingClientRect();
        return [parseFloat(style.paddingTop), parseFloat(style.paddingLeft), parseFloat(style.paddingRight),
          box.top + parseFloat(style.paddingTop) - slot.top, box.left + parseFloat(style.paddingLeft) - slot.left];
      });
      return {minimum, offsets};
    });
    ensure(padding.offsets.every(n => n >= Math.max(12, padding.minimum) - .01),
      `${label}: chain header inset ${JSON.stringify(padding)}`);
    if (project === 'fprime-health' && await page.locator('html').getAttribute('data-context') === 'hephaestus') {
      ensure(await page.locator('.workflow-content > .rgd-slot [data-rgd-mounted]').count() === 2,
        `${label}: missing interactive F Prime diagrams`);
    }
    const trialShift = integration ? await trialInteractions(page, project, label) : 0;
    if (project === 'isolette') {
      const chain = page.locator('#chain');
      const source = chain.locator('svg.rgd-svg:visible a[data-node="source"]');
      await pick(page, source, '#chain-file-source');
      await checkCode(page, label);
      await chain.locator('[data-chain-close]').click();
      ensure(!await chain.locator('.atlas-chain__drawer').isVisible(), `${label}: Close left the drawer open`);
      // Opening the drawer resizes the drawing. Double-click the source at
      // its new position so both pointer events reach the same file.
      await pick(page, source, '#chain-file-source');
      await pick(page, source, '#chain-file-source', true);
      await chain.getByRole('button', {name: 'Enter full screen'}).click();
      await checkSelection(chain, '#chain-file-source', 'File details');
      await chain.locator('.atlas-chain__selection button').click();
      await chain.getByRole('button', {name: 'Exit full screen'}).click();
      await chain.locator('[data-rg-full]').waitFor({state: 'detached'});
      await openStep(page, 'chain-step-export');
      await chain.locator('[data-chain-close]').click();
    }
    const trail = page.locator('[data-source-trail]');
    const measure = () => trail.evaluate(root => {
      const body = root.querySelector('.source-trail__body').getBoundingClientRect();
      const turn = root.querySelector('[data-selected-step] .source-trail__turn').getBoundingClientRect();
      return [body.height, turn.top - body.top, turn.height];
    });
    const first = await measure();
    let shift = 0;
    for (const link of await trail.locator('.source-trail__index a').all()) {
      const address = await link.getAttribute('href');
      await link.press('Enter');
      await page.locator(`${address} h3:focus`).waitFor();
      const now = await measure();
      shift = Math.max(shift, ...now.map((value, i) => Math.abs(value - first[i])));
      ensure(shift <= .5, `${label}: sources moved ${shift}px at ${address}`);
    }
    ensure(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `${label}: page overflow`);
    if (integration) {
      const heading = page.locator('.project-trial h3.trial-static').nth(1);
      const tab = await guideMatch(page, url, {find: await heading.textContent()}, label);
      ensure(tab === 'trial-tab-2', `${label}: guide did not select and highlight the second tab`);
    }
    if (project === 'isolette') {
      // Firefox returns fractional scroll offsets. Check both readings to 0.01 px.
      ensure(Math.max(shift, trialShift).toFixed(2) === '0.00', `${label}: Isolette controls moved`);
    }
    console.log(`${label}: trial shift ${trialShift.toFixed(2)}px, source shift ${shift.toFixed(2)}px`);
  }
  // Walk the published index once per project. The row number disambiguates
  // repeated passages, including the hundreds of service requirements.
  if (integration && viewport.width === 390) {
    const queries = await page.evaluate(() => {
      const route = document.querySelector('[data-guide-search]').dataset.page;
      const [, , rows] = window.RegenGuideIndex.find(([path]) => path === route);
      return rows.map(([, text], at) => ({find: text.slice(0, 32).trimEnd(), at}));
    });
    for (const query of queries) await guideMatch(page, url, query, project);
    console.log(`${project}: revealed ${queries.length} guide passages`);
  }
}

// Each witness uses its published file rather than a second copy of the
// publisher's table. No network request is needed to follow an offline trail.
export async function projectSources(page, url, project, width, scripts, captures) {
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));
  await page.setViewportSize({width, height: width < 700 ? 740 : 900});
  const read = async relative => {
    const target = new URL(relative, url);
    ensure(target.origin === new URL(url).origin, `Not a local source: ${target}`);
    if (target.protocol === 'file:') return (await import('node:fs/promises')).readFile(target, 'utf8');
    const response = await page.request.get(target.href, {maxRedirects: 0});
    ensure(response.ok(), `Missing source: ${target}`);
    return response.text();
  };
  const manifest = JSON.parse(await read('source-trace.json'));
  ensure(manifest.project === project && manifest.steps.length, `${project}: no source trace`);
  const root = `#${manifest.anchor}`;
  await page.goto(`${url}${root}`);
  if (scripts) await settled(page);
  const trail = page.locator(root);
  const links = trail.locator('.source-trail__index a');
  const pages = trail.locator('[data-trail-step]');
  const compare = trail.locator('[data-trail-compare]');
  const fits = async () => ensure(await trail.evaluate(node =>
    document.documentElement.scrollWidth <= innerWidth && node.scrollWidth <= node.clientWidth + 1 &&
    [...node.querySelectorAll('figure')].every(figure => figure.scrollWidth <= figure.clientWidth + 1)),
  `${project}: clipped source trace at ${width}`);
  ensure(await links.count() === manifest.steps.length && await compare.isVisible() === scripts,
    `${project}: wrong source controls`);
  if (!scripts && project === 'fprime-health') {
    ensure(await page.locator('.project-trial [data-trial-panel] h3:visible').count() === 2 &&
      !await page.locator('.project-trial .trial-live:visible').count(), 'Missing static exercise');
  }
  if (!scripts) {
    ensure(await pages.locator('figure:visible').count() === manifest.steps.length,
      `${project}: the static reading omits sources`);
    const [heading, description] = await page.locator('#doc-chain-view-steps-0').evaluate(view =>
      ['h2', 'p'].map(tag => {
        const child = view.querySelector(':scope > ' + tag);
        return child.getBoundingClientRect().left + parseFloat(getComputedStyle(child).paddingLeft);
      }));
    ensure(Math.abs(heading - description) <= .5,
      `${project} ${width}: static chain heading and description start at ${heading}px and ${description}px`);
  }
  for (const [i, step] of manifest.steps.entries()) {
    const address = `${root}-${i + 1}`;
    const current = page.locator(address);
    await links.nth(i).press('Enter');
    await page.waitForURL(`${url}${address}`);
    if (scripts) {
      await page.locator(`${address} h3:focus`).waitFor();
      ensure(await trail.locator('[aria-current="step"]').getAttribute('href') === address,
        `${project}: wrong current source`);
      ensure(await trail.locator('[data-trail-step]:visible').count() === 1,
        `${project}: competing source steps`);
    }
    const original = await current.locator('figcaption a').getAttribute('href');
    ensure(original === `../records/${step.source}.txt`, `${project}: wrong original at ${address}`);
    const kept = (await read(original)).split('\n').slice(step.first_line - 1, step.last_line)
      .join('\n').replace(/\r$/, '');
    ensure(kept === step.quote, `${project}: source bytes differ at ${address}`);
    const display = await current.locator('figure code').textContent();
    ensure(display === kept.replace(/\r\n?/g, '\n'), `${project}: inaccurate displayed quote at ${address}`);
    await fits();
  }
  ensure(await trail.locator('.source-trail__gap').isVisible(), `${project}: unresolved evidence hidden`);
  if (scripts) {
    await page.goBack();
    await page.locator(`${root}-${manifest.steps.length - 1} h3:focus`).waitFor();
    await compare.press('Space');
    ensure(await pages.locator('figure:visible').count() === manifest.steps.length,
      `${project}: comparison did not show all steps`);
    await fits();
    await compare.press('Space');
    ensure(await pages.locator('figure:visible').count() === 1 &&
      await compare.evaluate(node => node === document.activeElement),
    `${project}: comparison did not restore the selected source and button focus`);
    await page.reload();
    await page.locator(`${root}-${manifest.steps.length - 1}:visible`).waitFor();
    await page.locator(`${root}-${manifest.steps.length - 1} .source-trail__turn a`).last().press('Enter');
    await page.locator(`${root}-${manifest.steps.length} h3:focus`).waitFor();
    if (project === 'fprime-health') {
      const count = page.locator('#trial');
      const output = page.locator('[data-trial] output');
      await count.press('ArrowRight');
      ensure((await output.innerText()).includes('emit the fatal event first'), 'Fatal threshold missed');
      await count.press('ArrowRight');
      ensure((await output.innerText()).includes('Past the equality check'), 'Equality turned into a lower bound');
    }
    if (project === 'score-delivery') {
      const result = page.locator('[data-lookup] output');
      await page.locator('#load-default').press('Space');
      ensure((await result.innerText()).includes('no value'), 'An ignored default leaked into the lookup');
      await page.locator('#written-zero').press('Space');
      await page.locator('#load-default').press('Space');
      ensure((await result.innerText()).includes('Result: 0.'), 'The default overrode a written zero');
    }
  }
  if (captures) await trail.screenshot({path: `${captures}/${project}-${width}-sources-${scripts ? 'live' : 'static'}.png`});
  ensure(!errors.length, errors.join('; '));
}

export async function incidentStory(page, url, project, width, captures) {
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await page.setViewportSize({width, height: width === 390 ? 844 : 900});
  await page.goto(url);
  const story = page.locator('[data-story]');
  const frame = story.locator('[data-current]');
  const output = story.locator('output');
  const ledger = story.locator('[data-story-workflow]');
  const rules = [
    'CX-ADD-CLAIM-FIRST',
    project === 'satellite' ? 'CX-ADD-TRANSFORM / CX-ADD-GRAPH-IMPACT' : 'CX-ADD-TRANSFORM',
    project === 'amr' ? 'CX-ADD-GRAPH-IMPACT / CX-ADD-CHALLENGE' : 'CX-ADD-CHALLENGE',
    {medical: 'CX-DOC-DIAG-WARNING', amr: 'CX-DOC-CLAIMS'}[project] || 'CX-ADD-CHALLENGE',
    'CX-ADD-BUNDLE-GATE / CX-ADD-SEPARATION',
  ];
  const checkGate = async index => {
    const active = ledger.locator('[aria-current="step"]');
    const panel = ledger.locator('[data-stage-panel]:visible');
    ensure(await active.getAttribute('data-stage') === String(index) &&
      await panel.getAttribute('data-stage-panel') === String(index) &&
      await panel.locator('[data-rule]').innerText() === rules[index],
    `${project}: expected stage ${index + 1} with ${rules[index]}`);
  };
  const geometry = () => story.evaluate(root => {
    const box = selector => {
      const {top, height} = root.querySelector(selector).getBoundingClientRect();
      return {top, height};
    };
    return {
      primary: box('[data-current] :is([data-next], [data-evidence], [data-return])'),
      back: box('[data-back]'), stage: box('.story-spread'), scrollY,
    };
  });
  const button = name => story.getByRole('button', {name, exact: true});
  const expectText = async (target, text) => ensure((await target.innerText()).includes(text), `Expected ${text} in ${await target.innerText()}`);
  const capture = async name => {
    await settled(page);
    ensure(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), 'Story overflows the page');
    const subject = name === 'opening' ? story : story.locator('.story-spread');
    await subject.screenshot({path: `${captures}/${project}-${width}-${name}.png`});
  };
  await expectText(story.locator('[data-progress]'), 'Act 1 of 5');
  await capture('opening');
  await story.locator('.story-bar').evaluate(bar => bar.scrollIntoView({block: 'start', behavior: 'instant'}));
  // The dock can sit below the fold when the scene controls wrap. Bring it
  // into view once, before measuring that all five turns stay in place.
  await frame.locator('[data-next]').evaluate(next => next.scrollIntoView({block: 'nearest', behavior: 'instant'}));
  await settled(page);
  const initial = await geometry();
  // BiDi's element click can scroll a visible control to the centre before
  // pointerdown. Hit-test and click its existing position to measure only
  // scrolling caused by the page.
  const clickInPlace = async control => {
    const point = await control.evaluate(el => {
      const box = el.getBoundingClientRect();
      const x = box.left + box.width / 2;
      const y = box.top + box.height / 2;
      return el.contains(document.elementFromPoint(x, y)) ? {x, y} : null;
    });
    ensure(point, `${project}: control obscured or outside the viewport`);
    await page.mouse.click(point.x, point.y);
  };
  const checkTurn = async index => {
    await settled(page);
    const now = await geometry();
    ensure(now.scrollY === initial.scrollY, `${project}: page scrolled at act ${index + 1}`);
    for (const key of ['primary', 'back', 'stage']) {
      const box = now[key];
      ensure(box.height >= 44 && Math.abs(box.top - initial[key].top) <= 1 &&
        Math.abs(box.height - initial[key].height) <= 1,
      `${project}: ${key} moved at act ${index + 1}: ${JSON.stringify(initial[key])} to ${JSON.stringify(box)}`);
    }
    ensure(await frame.locator('.story-frame__body').evaluate(body => body.scrollTop === 0 &&
      document.documentElement.scrollWidth <= innerWidth), 'Scrolled frame or horizontal overflow');
    await checkGate(index);
  };
  await checkTurn(0);
  await frame.locator('[data-next]').press('Enter');
  ensure(await frame.locator('h2').evaluate(title => title === document.activeElement), 'Lost focus on page turn');
  await expectText(story.locator('[data-progress]'), 'Act 2 of 5');
  await checkTurn(1);
  const positions = () => story.locator('[data-point]').evaluateAll(items => items.map(el => el.getBoundingClientRect().left));
  const before = await positions();
  await clickInPlace(story.locator('[data-point]').nth(1));
  await checkTurn(1);
  ensure(JSON.stringify(before) === JSON.stringify(await positions()), 'Scene controls shifted on inspection');
  await button('Return to scene').press('Enter');
  await checkTurn(1);
  await frame.locator('.story-frame__body').evaluate(body => { body.scrollTop = body.scrollHeight; });
  await expectText(story.locator('[data-progress]'), 'Act 2 of 5');
  await clickInPlace(button('Back'));
  await expectText(story.locator('[data-progress]'), 'Act 1 of 5');
  await checkTurn(0);
  for (let i = 1; i < 5; i++) {
    await clickInPlace(frame.locator('[data-next]'));
    await checkTurn(i);
  }
  await expectText(story.locator('[data-progress]'), 'Act 5 of 5');
  await frame.locator('[data-evidence]').click();
  ensure(await page.locator('#host-tests').evaluate(details => details.open), 'Host checks stayed closed');
  await button('Replay').click();
  await expectText(story.locator('[data-progress]'), 'Act 1 of 5');
  await checkGate(0);
  if (project === 'satellite') {
    const slider = story.getByRole('slider');
    await slider.press('ArrowRight');
    await expectText(output, 'B: 8 mdeg');
    await expectText(output, '4102 repeats');
    await slider.press('End');
    await expectText(output, '4105 is new');
  } else if (project === 'automotive') {
    await button('Lose B').click();
    await expectText(output, 'maneuver on A');
    await button('Restore B').press('Enter');
    await expectText(output, 'B restored. Minimum-risk maneuver on A remains latched.');
    await button('Age A to 90 ms').click();
    await expectText(output, 'Emergency request latched');
    await button('Start a new run').click();
    await button('Age A to 90 ms').click();
    await expectText(output, 'maneuver on B');
  } else if (project === 'medical') {
    await button('Scan 42 Epoch 8').click();
    await expectText(output, 'Epoch mismatch');
    await button('Scan 42 Epoch 7').press('Enter');
    await expectText(output, 'Abort still latched');
    await button('New acquisition').click();
    await button('Scan 42 Epoch 7').click();
    await expectText(output, 'Frame 0 accepted');
  } else {
    await expectText(output, '2790 mm required');
    await story.getByRole('slider').first().press('Home');
    await expectText(output, '2790 mm required');
    await story.getByRole('slider').last().press('Home');
    await expectText(output, '540 mm required');
    await expectText(output, 'still block motion');
  }
  await button('Full text').click();
  ensure(await story.locator('[data-act]:visible').count() === 5, 'Missing acts in full text');
  ensure(!await ledger.isVisible(), 'The live ledger covered full text');
  await button('Story').click();
  await ledger.locator('[data-stage="2"]').click();
  await checkGate(2);
  await expectText(story.locator('[data-progress]'), 'Act 3 of 5');
  await page.locator('#host-tests').evaluate(panel => { panel.open = false; });
  await ledger.locator('a[href="#host-tests"]').click();
  ensure(await page.locator('#host-tests').evaluate(details => details.open), 'Ledger did not reveal the host trace');
  await button('Replay').click();
  await expectText(story.locator('[data-progress]'), 'Act 1 of 5');
  ensure(!errors.length, errors.join('; '));
}

// A straight line can have zero geometric width or height. Its caption
// paints separately, so check the live drawing and the focused link's extent.
const drawingFocus = page => page.waitForFunction(() => {
  const link = document.querySelector('#chain svg a:focus');
  if (!link || !link.ownerSVGElement.getBoundingClientRect().width) return false;
  const {width, height} = link.getBoundingClientRect();
  return width > 0 || height > 0;
});

async function checkCode(page, label) {
  const chain = page.locator('#chain');
  const results = [];
  for (const link of await chain.locator('.atlas-chain__records a').all()) {
    await link.press('Enter');
    const record = chain.locator('[data-chain-current]');
    const blocks = await record.locator('pre').evaluateAll(nodes => {
      // Canvas resolves both rgb() and color-mix() to the same sRGB bytes.
      const ctx = document.createElement('canvas').getContext('2d', {willReadFrequently: true});
      const luminance = color => {
        ctx.fillStyle = color;
        ctx.fillRect(0, 0, 1, 1);
        const [r, g, b] = Array.from(ctx.getImageData(0, 0, 1, 1).data, v => {
          const n = v / 255;
          return n <= .04045 ? n / 12.92 : ((n + .055) / 1.055) ** 2.4;
        });
        return .2126 * r + .7152 * g + .0722 * b;
      };
      return nodes.map(pre => {
        const area = pre.getBoundingClientRect();
        const copy = pre.querySelector('.code-tools button').getBoundingClientRect();
        const code = pre.querySelector('code');
        const colors = new Set([...code.querySelectorAll('span[class^="tk-"]')].map(t => getComputedStyle(t).color));
        const bg = luminance(getComputedStyle(pre).backgroundColor);
        const contrast = Math.min(...Array.from(colors, color => {
          const fg = luminance(color);
          return (Math.max(fg, bg) + .05) / (Math.min(fg, bg) + .05);
        }));
        return {syntax: code.dataset.syntax, contrast, colors: colors.size,
          inside: copy.width > 0 && copy.top > area.top && copy.bottom < area.bottom &&
            copy.left > area.left && copy.right < area.right && copy.bottom <= code.getBoundingClientRect().top};
      });
    });
    for (const block of blocks) {
      ensure(block.inside && block.colors && block.contrast >= 4.8, `${label}: ${JSON.stringify(block)}`);
      results.push(block);
    }
  }
  for (const syntax of ['Sphinx-Needs', 'ReqIF', 'SysML v2', 'TOML', 'JSON', 'sh']) {
    ensure(results.some(row => row.syntax === syntax), `${label}: missing ${syntax} excerpt`);
  }
  console.log(`${label}: ${results.length} Copy buttons inside blocks, minimum token contrast ${Math.min(...results.map(row => row.contrast)).toFixed(2)}:1`);
}

async function pick(page, item, hash, twice = false) {
  const chain = page.locator('#chain');
  await chain.evaluate(root => root.scrollIntoView({block: 'center', behavior: 'instant'}));
  await settled(page);
  const fit = chain.getByRole('button', {name: 'Fit the whole drawing'});
  if (await fit.isEnabled()) {
    await fit.click();
    // BiDi can center the Fit button, leaving the top of the drawer offscreen.
    await chain.evaluate(root => root.scrollIntoView({block: 'center', behavior: 'instant'}));
  }
  await settled(page);
  // Hit-test at the visible pointer position so BiDi cannot recenter the page.
  const point = await item.evaluate(node => {
    const box = node.getBoundingClientRect();
    const x = box.x + box.width / 2, y = box.y + box.height / 2;
    return node.contains(document.elementFromPoint(x, y)) ? {x, y, top: scrollY} : null;
  });
  ensure(point, `${hash}: drawing target obscured or outside the viewport`);
  await page.mouse.click(point.x, point.y, {clickCount: twice ? 2 : 1});
  await checkDrawer(page, hash);
  ensure(await page.evaluate(() => scrollY) === point.top, `${hash}: selection moved the page`);
}

async function checkSelection(chain, hash, name) {
  const cue = chain.locator('.atlas-chain__selection:visible');
  const link = cue.getByRole('link', {name});
  await link.waitFor();
  ensure(await link.getAttribute('href') === hash &&
    await cue.locator('a[download]').getAttribute('href') === await chain.locator(`${hash} [download]`).getAttribute('href'),
    `${hash}: fullscreen links point to a different record`);
  ensure(await cue.evaluate(panel => {
    const area = panel.getBoundingClientRect();
    const actions = [...panel.querySelectorAll('a,button')];
    return actions.length === 3 && actions.every(action => {
      const box = action.getBoundingClientRect();
      return action.querySelector('svg') && box.top >= area.top && box.bottom <= area.bottom &&
        box.left >= area.left && box.right <= area.right;
    });
  }), `${hash}: clipped or missing fullscreen actions`);
}

async function checkDrawer(page, hash) {
  await settled(page);
  ensure(await page.locator('#chain').evaluate((chain, hash) => {
    const nav = chain.querySelector('.atlas-chain__drawer > .atlas-chain__nav');
    const back = nav?.querySelector('[data-chain-return]')?.getBoundingClientRect();
    const heading = chain.querySelector('[data-chain-current] h3')?.getBoundingClientRect();
    return location.hash === hash && chain.querySelector('[data-chain-current]')?.id === hash.slice(1) &&
      document.documentElement.scrollWidth <= innerWidth && chain.scrollWidth <= chain.clientWidth + 1 &&
      !chain.querySelector('.atlas-chain__selection:not([hidden])') && back?.height >= 44 && back.top >= 0 && back.bottom <= innerHeight &&
      heading?.height > 0 && heading.top >= back.bottom && heading.bottom <= innerHeight &&
      nav.querySelector('[aria-current="location"]')?.hash === hash &&
      chain.querySelector('.rgd-slot').getBoundingClientRect().height > 0;
  }, hash), `${hash}: expected the selected record, Back to diagram and heading in view together`);
}

async function openStep(page, id) {
  const chain = page.locator('#chain');
  const edge = id.slice('chain-step-'.length);
  const close = chain.locator('[data-chain-close]');
  if (await close.isVisible()) await close.click();
  await pick(page, chain.locator(`svg.rgd-svg:visible [data-edge-label="${edge}"]`), `#${id}`);
}

async function checkStepRows(page) {
  const steps = await page.locator('[data-chain-detail][data-kind="step"]').evaluateAll(nodes => nodes.map(n => n.id));
  ensure(steps.length, 'The project has no step details to check.');
  for (const step of steps) {
    await openStep(page, step);
    const rows = await page.locator('[data-chain-current] .atlas-chain__checks > li').evaluateAll(rows => {
      const range = document.createRange();
      const bounds = node => node.getBoundingClientRect();
      const inside = (inner, outer) => inner.left >= outer.left - 1 && inner.right <= outer.right + 1;
      return rows.map(row => {
        const label = row.querySelector('.atlas-chain__check-name');
        const value = row.querySelector('.atlas-chain__check-value');
        const mark = bounds(row.querySelector('.atlas-mark'));
        const words = [...label.textContent.matchAll(/\S+/g)].map(word => {
          range.setStart(label.firstChild, word.index);
          range.setEnd(label.firstChild, word.index + word[0].length);
          return [...range.getClientRects()];
        });
        range.selectNodeContents(value);
        const line = words[0][0];
        const center = mark.top + mark.height / 2;
        return {
          label: label.textContent,
          whole: words.every(rects => rects.length === 1 && rects[0].width <= bounds(label).width + 1),
          fits: inside(bounds(row), bounds(row.closest('[data-chain-detail]'))) &&
            [...words.flat(), ...range.getClientRects()].every(rect => inside(rect, bounds(row))),
          aligned: center >= line.top && center <= line.bottom && mark.right <= line.left + 1,
        };
      });
    });
    ensure(rows.length, `${step}: the conversion has no check rows.`);
    for (const row of rows) {
      ensure(row.whole, `${step}: "${row.label}" is narrower than a word it contains.`);
      ensure(row.fits, `${step}: "${row.label}" or its value runs outside the article.`);
      ensure(row.aligned, `${step}: the mark for "${row.label}" is not beside its first line.`);
    }
    await page.keyboard.press('Escape');
    await settled(page);
    await drawingFocus(page);
    ensure(await page.evaluate(edge => location.hash === '#chain' &&
      document.activeElement.dataset.rgdSelectId === edge, step.slice('chain-step-'.length)),
      `${step}: Escape did not return to the conversion link.`);
  }
}

export async function requirementsChainArrival(page, url) {
  const errors = [];
  const onError = error => errors.push(error.message);
  page.on('pageerror', onError);
  try {
    await page.goto(url);
    await page.waitForSelector('[data-atlas-chain][data-chain-ready]');
    await settled(page);
    const chain = page.locator('#chain');
    if (!await page.locator('[data-story]').count()) {
      ensure(await page.locator('.project-workflow li a').count() === 4, 'Incomplete integration handoff');
    }
    ensure(!new URL(page.url()).hash && !await chain.locator('[data-chain-detail]:visible').count(),
      'A fragmentless project should start without a detail selected.');
    ensure(await page.evaluate(() => {
      const ids = [...document.querySelectorAll('[id]')].map(n => n.id);
      return new Set(ids).size === ids.length;
    }), 'Project contains duplicate fragment IDs.');
    await chain.evaluate(root => root.scrollIntoView({block: 'center', behavior: 'instant'}));
    await settled(page);
    const entry = chain.locator('svg.rgd-svg:visible a[data-node][tabindex="0"]');
    const id = await entry.getAttribute('data-node');
    const file = `#chain-file-${id}`;
    await entry.press('Enter');
    await checkDrawer(page, file);
    // Opening the drawer can switch responsive drawings. Follow the same
    // file in the visible SVG even when the keyboard tab stop moves.
    const first = chain.locator(`svg.rgd-svg:visible a[data-node="${id}"]`);
    const next = await first.evaluate(node => {
      const edge = [...document.querySelectorAll('#chain [data-detail-edge] pre code')]
        .map(n => JSON.parse(n.textContent)).find(e => e.from === node.dataset.node);
      const target = node.ownerSVGElement.querySelector(`[data-node="${edge.to}"]`);
      const a = node.getBoundingClientRect(), b = target.getBoundingClientRect();
      return Math.abs(a.x - b.x) > Math.abs(a.y - b.y) ? 'ArrowRight' : 'ArrowDown';
    });
    await first.focus();
    await page.keyboard.press(next);
    ensure(await chain.locator('svg [data-node]:focus[data-selected]').count() === 1,
      'Arrow navigation did not follow the drawing.');
    ensure(await chain.locator('[data-chain-current]').getAttribute('id') !== file.slice(1),
      'Arrow navigation did not update the drawer.');
    await first.focus();
    await page.keyboard.press('Shift+Enter');
    await page.locator(`${file} h3:focus`).waitFor();
    await checkDrawer(page, file);
    const conversion = page.locator(`${file} a[href^="#chain-step-"]`).first();
    const step = await conversion.getAttribute('href');
    await conversion.press('Enter');
    await page.locator(`${step} h3:focus`).waitFor();
    await checkDrawer(page, step);
    await page.goBack();
    await page.locator(`${file} h3:focus`).waitFor();
    await page.goForward();
    await page.locator(`${step} h3:focus`).waitFor();
    await page.keyboard.press('Escape');
    await drawingFocus(page);
    ensure(new URL(page.url()).hash === '#chain', 'Escape did not return to the diagram.');
    await page.goto('about:blank');
    await page.goto(new URL(step, url).href);
    await page.locator(`${step} h3:focus`).waitFor();
    await checkDrawer(page, step);
    await chain.locator(`.atlas-chain__nav a[href="${file}"]`).click();
    await page.locator(`${file} h3:focus`).waitFor();
    await checkDrawer(page, file);
    const invalidViews = await page.evaluate(step => {
      const detail = [...document.querySelectorAll('[data-chain-detail]')];
      const file = detail.find(node => node.id.startsWith('chain-file-'));
      const noScene = detail.find(node => node.id.startsWith('chain-step-') && !node.querySelector('[data-chain-explore]'));
      return [[file && `#${file.id}`, 'coverage'], [noScene && `#${noScene.id}`, 'coverage'], [step, 'other'], [step, '']];
    }, step);
    for (const [subject, view] of invalidViews) {
      if (!subject) continue;
      await page.goto('about:blank');
      await page.goto(new URL(`${subject}/${view}`, url).href);
      await page.locator(`${subject} h3:focus`).waitFor();
      ensure(new URL(page.url()).hash === subject, `${subject}/${view}: address did not return to the selected subject.`);
      await page.keyboard.press('Escape');
      await drawingFocus(page);
    }
    await checkStepRows(page);
    ensure(!errors.length, `Direct step link raised a page error: ${errors.join('; ')}`);
  } finally {
    page.off('pageerror', onError);
  }
}

export async function requirementsChainCoverage(page, url, viewport) {
  if ([390, 1440].includes(viewport.width)) await projectPresentation(page, url, viewport);
  await page.setViewportSize(viewport);
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));
  page.on('console', e => errors.push(e.text()));
  await page.goto(url);
  await settled(page);
  const steps = await page.locator('[data-chain-detail]:has([data-chain-explore])').evaluateAll(nodes => nodes.map(n => n.id));
  ensure(steps.length, 'No measured step provides a trace.');
  for (const id of steps) {
    await openStep(page, id);
    ensure(!await page.locator(`script[src$="/${id.slice('chain-step-'.length)}.coverage.js"]`).count(),
      `${id}: scene loaded before the reader asked for it.`);
    const action = page.locator(`#${id} [data-chain-explore]`);
    await action.click();
    // The scene title is the step heading without its short action label.
    const heading = await page.locator(`#${id} h3`).textContent();
    const title = heading.replace(/^[^:]+: /, '');
    ensure(title && title !== heading, `${id}: missing step title.`);
    const dialog = page.getByRole('dialog', {name: title, exact: true});
    await dialog.waitFor();
    ensure(new URL(page.url()).hash.startsWith(`#${id}/coverage`), 'Missing trace address.');
    ensure(await dialog.getByRole('tab').count() > 0, 'No explorer question tabs.');
    const coverage = dialog.getByRole('tab', {name: 'Coverage & exclusions', exact: true});
    await coverage.click();
    await dialog.getByRole('button', {name: 'Exclusions and omissions'}).waitFor();
    await dialog.getByText('Carried', {exact: true}).first().waitFor();
    ensure(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), 'Trace overflowed the page.');
    await page.goBack();
    await dialog.waitFor({state: 'hidden'});
    await page.waitForFunction(edge => {
      const link = document.activeElement;
      return link?.dataset.rgdSelectId === edge && link.matches('#chain svg a.rgd-edge-select') &&
        link.ownerSVGElement.getBoundingClientRect().width > 0 && link.querySelector('[data-selected]')?.getScreenCTM();
    }, id.slice('chain-step-'.length));
    await page.goForward();
    await dialog.waitFor();
    await page.reload();
    await dialog.waitFor();
    await dialog.getByRole('button', {name: 'Back to the chain'}).click();
    await action.waitFor();
    ensure(new URL(page.url()).hash === `#${id}`, 'Back did not restore the measured step.');
    await page.keyboard.press('Escape');
    await drawingFocus(page);
    await openStep(page, id);
    const chain = page.locator('#chain');
    await chain.getByRole('button', {name: 'Enter full screen'}).click();
    await chain.locator('[data-rg-full]').waitFor();
    await checkSelection(chain, '#' + id, 'Conversion details');
    await chain.getByRole('link', {name: 'Conversion details'}).press('Enter');
    await chain.locator('[data-rg-full]').waitFor({state: 'detached'});
    await page.locator(`#${id} h3:focus`).waitFor();
    await page.keyboard.press('Escape');
    await drawingFocus(page);
  }
  ensure(!errors.length, errors.join('; '));
}

