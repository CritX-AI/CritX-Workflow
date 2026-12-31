// Parent-run with a fresh browser page against built manual files.
import assert from 'node:assert/strict';
import {join} from 'node:path';

export async function reviewExample(page, url, captures, width) {
  const phone = width === 390;
  await page.setViewportSize({width, height: phone ? 844 : 900});
  const requests = [], errors = [];
  const log = r => requests.push({method: r.method(), url: r.url(), cookie: !!r.headers().cookie});
  page.on('request', log);
  page.on('pageerror', e => errors.push(e.message));
  page.on('console', e => errors.push(e.text()));
  page.on('requestfailed', r => errors.push(r.url()));
  await page.goto(url);
  await page.waitForSelector('#blocks [data-target]');
  await page.evaluate(() => document.fonts.ready);
  const button = name => page.getByRole('button', {name, exact: true});
  const shot = name => page.screenshot({path: join(captures, `${name}-${width}.png`)});
  const enter = async loc => { await loc.focus(); await loc.press('Enter'); };
  const state = () => page.evaluate(async () => (await reviewStudioTransport('/api/state')).json());
  const boxes = () => page.evaluate(() => [...document.querySelectorAll('.mast, #workspace, .phone-tabs, .desk > section')]
    .map(n => n.getBoundingClientRect()).filter(r => r.width && r.height)
    .map(({x,y,width,height}) => [x,y,width,height].map(Math.round))
    .sort((a,b) => a[1]-b[1] || a[0]-b[0] || a[2]-b[2] || a[3]-b[3]));
  const tape = await page.evaluate(() => reviewRecording);
  let expected = tape.initial;
  const turns = tape.acts.map(({request, set, unset}) => {
    expected = {...expected, ...set};
    for (const k of unset) delete expected[k];
    return {request, expected};
  });
  assert.deepEqual(await state(), tape.initial);
  await shot('open');
  await enter(page.locator('#undo'));
  await page.waitForFunction(() => feedback.textContent.startsWith('Not part of this example.'));
  assert.deepEqual(await state(), tape.initial);
  const changes = page.locator('.source-diff');
  assert.ok(await changes.locator('.added').isVisible());
  assert.match(await changes.locator('.deleted').innerText(), /sample == low \{/);
  assert.match(await changes.locator('.added').innerText(), /sample == low \|\| sample == high/);
  const seen = new Set();
  for (const turn of phone ? turns.filter(t => t.request.type === 'ask').reverse() : turns.filter(t => t.request.type === 'ask')) {
    const {document, target, task, request} = turn.request;
    const line = page.locator(`.source-line[data-target="${target}"]`);
    if (await page.evaluate(() => ui.doc) !== document || task === 'explain') {
      await enter(page.locator(`#review-steps [data-file="${document}"]`));
    } else await line.click();
    assert.equal(await line.getAttribute('aria-current'), 'location');
    await enter(button('Ask agent'));
    await page.getByLabel('Agent task').selectOption(task);
    if (request) await page.getByLabel('Request', {exact:true}).fill(request);
    const before = await boxes();
    await enter(button('Send request'));
    const answer = turn.expected.remarks.find(r => r.id === turn.expected.answer);
    await page.locator(`[data-answer="${answer.id}"]`).first().waitFor({state:'visible'});
    assert.deepEqual(await boxes(), before);
    const now = await state();
    assert.deepEqual(now.remarks.find(r => r.id === now.answer), answer);
    seen.add(answer.id);
    assert.deepEqual(new Set(now.remarks.filter(r => r.turn).map(r => r.id)), seen);
    if (!phone) assert.deepEqual(now, turn.expected);
    if (task === 'explain' && document.endsWith('lib.rs')) await shot('selection');
    if (task === 'propose') assert.ok(answer.proposal);
  }
  const units = page.locator('#queue details').filter({has: page.locator('summary', {hasText: 'Finish review'})});
  await enter(button('3. Judge'));
  const judges = turns.filter(t => t.request.type === 'judge');
  for (const turn of phone ? judges.reverse() : judges) {
    if (phone) await enter(page.locator('.phone-tabs [data-tab="queue"]'));
    const {unit, verdict} = turn.request;
    const index = tape.initial.units.findIndex(u => u.id === unit);
    const selected = tape.initial.units[index];
    if (await page.evaluate(() => ui.doc) !== selected.document) {
      await page.locator('#blocks').press(selected.document.endsWith('tests.rs') ? ']' : '[');
    }
    const localIndex = tape.initial.units.filter(u => u.document === selected.document).findIndex(u => u.id === unit);
    const row = units.locator('.unit').nth(localIndex);
    const before = await boxes();
    await enter(row.getByText(verdict === 'clean' ? 'Reviewed: no findings' : 'Reviewed: has findings', {exact:true}));
    if (verdict === 'finding') {
      await page.locator('#inspector input[type=checkbox]').press('Space');
      await enter(button('Record findings'));
    } else if (await button('Record no findings').isVisible()) await enter(button('Record no findings'));
    await page.waitForFunction(i => view.units[i].judged, index);
    const now = await state();
    assert.equal(await page.evaluate(() => feedback.textContent), now.history[0]);
    assert.deepEqual(now.units[index], turn.expected.units[index]);
    if (!phone) assert.deepEqual(now, turn.expected);
    assert.deepEqual(await boxes(), before);
  }
  if (phone) await enter(page.locator('.phone-tabs [data-tab="queue"]'));
  await units.scrollIntoViewIfNeeded();
  await shot('judgement');
  await page.keyboard.press('Control+s');
  await enter(button('Example record'));
  const saved = await state();
  assert.equal(saved.unjudged, 0);
  assert.deepEqual(saved.receipt, expected.receipt);
  if (!phone) assert.deepEqual(saved, expected);
  assert.equal(await page.locator('#record-units li').count(), 3);
  await shot('record');
  await enter(page.locator('#record-dialog summary'));
  assert.deepEqual(JSON.parse(await page.locator('#record-dialog pre').innerText()), tape.record);
  assert.deepEqual(errors, []);
  const base = new URL('.', url);
  for (const r of requests) {
    assert.equal(r.method, 'GET'); assert.equal(r.cookie, false);
    assert.equal(new URL(r.url).origin, base.origin);
    assert.ok(r.url.startsWith(base.href));
    assert.match(r.url.slice(base.href.length), /^(index\.html|(studio|replay|recording)\.js|(studio|example)\.css|fonts\/[\w-]+\.woff2)$/);
  }
  assert.deepEqual(await page.context().cookies(), []);
  assert.equal(await page.evaluate(() => localStorage.length + sessionStorage.length), 0);
  return requests;
}
