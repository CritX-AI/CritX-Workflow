// Parent-run with an isolated Chromium page, a mutate-enabled Workflow CLI and Python 3.
import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {createHash} from 'node:crypto';
import {once} from 'node:events';
import {copyFile, mkdir, mkdtemp, readFile, rm, writeFile} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {isAbsolute, join} from 'node:path';
import {createInterface} from 'node:readline';
import {fileURLToPath} from 'node:url';

const fixtures = fileURLToPath(new URL('./fixtures/', import.meta.url));
const digest = text => createHash('sha256').update(text).digest('hex');

// No host settings or executables on PATH. Only the fixture can receive a turn.
async function session(page, binary, python, mode, check) {
  assert.ok(isAbsolute(binary) && isAbsolute(python));
  const root = await mkdtemp(join(tmpdir(), 'studio-assistance-'));
  const work = join(root, 'work'), config = join(root, 'config', 'critx-workflow');
  const field = mode === 'field';
  const name = field ? 'draft.md' : 'argument.json';
  try {
    await mkdir(work);
    await mkdir(config, {recursive:true});
    await writeFile(join(config, 'reviewer.json'), '{"person":"synthetic"}');
    await writeFile(join(config, 'review-agents.toml'), `[[harnesses]]
id='fixture'
adapter='acp'
command=${JSON.stringify(python)}
args=['-B',${JSON.stringify(join(fixtures, 'review_studio_agent.py'))},'generic-${mode}','one ; $HOME','*']
[[harnesses.models]]
id='fixture/custom'
label='Fixture'
efforts=['medium']
default_effort='medium'
`);
    if (field) {
      for (const file of [name, 'source.json', 'review.json'])
        await copyFile(join(fixtures, 'field-review', file), join(work, file));
    } else {
      await writeFile(join(work, 'limits.txt'), 'limits');
      await writeFile(join(work, name), JSON.stringify({
        format:'critx.assurance-case/2',
        case:{id:'alarm', title:'Alarm limits', subject:'Controller', root_goal:'G1', modules:[],
          revision:{number:1, predecessor_sha256:null}},
        nodes:[{id:'G1', kind:'goal', claim_kind:'design_goal', statement:'An alarm signals a limit violation.',
          status:'planned', undeveloped:true, uninstantiated:false},
          {id:'C', kind:'context', statement:'Operating limits', status:'planned', undeveloped:false,
            uninstantiated:false, cites:[{path:'limits.txt', sha256:'sha256:' + digest('limits')}]}],
        links:[{id:'LC', kind:'in_context_of', from:'G1', to:'C'}],
        authority_boundary:{domain_acceptance:false, external_authority:false},
      }));
    }
    const original = await readFile(join(work, name));
    const server = spawn(binary, ['review', name, '--studio', ...(field ? ['--import', 'review.json'] : [])], {
      cwd:work, stdio:['ignore', 'pipe', 'inherit'], env:{HOME:root, PATH:root,
        XDG_CONFIG_HOME:join(root, 'config'), XDG_STATE_HOME:join(root, 'state'), XDG_CACHE_HOME:join(root, 'cache')},
    });
    const exit = once(server, 'exit');
    try {
      const lines = createInterface({input:server.stdout});
      const [address] = await Promise.race([once(lines, 'line'), exit]);
      assert.ok(typeof address === 'string' && address.startsWith('http://127.0.0.1:'));
      await page.goto(address);
      await check(original);
      assert.deepEqual(await readFile(join(work, name)), original);
    } finally {
      server.kill('SIGINT');
      await exit;
    }
  } finally {
    await rm(root, {recursive:true, force:true});
  }
}

export async function studioAssistance(page, binary, python, width) {
  await page.setViewport({width, height:width < 760 ? 844 : 900});
  page.setDefaultTimeout(5000);
  const errors = [], actions = [];
  page.on('pageerror', e => errors.push(e.message));
  page.on('request', r => {
    if (r.url().endsWith('/api/action')) actions.push(JSON.parse(r.postData()));
  });
  const visible = selector => page.waitForSelector(selector, {visible:true});
  const press = async label => {
    const found = await page.evaluate(label => {
      const button = [...document.querySelectorAll('button')].find(b => b.checkVisibility() && b.textContent === label && !b.disabled);
      button?.focus();
      return document.activeElement === button;
    }, label);
    assert.ok(found, label);
    await page.keyboard.press('Enter');
  };
  const replace = (selector, text) => page.$eval(selector, (input, value) => {
    input.value = value;
    input.dispatchEvent(new Event('input', {bubbles:true}));
    input.focus();
  }, text);
  const control = async key => {
    await page.keyboard.down('Control');
    await page.keyboard.press(key);
    await page.keyboard.up('Control');
  };
  const fits = async selector => assert.ok(await page.$eval(selector, n => n.scrollWidth <= n.clientWidth + 1), selector);
  await session(page, binary, python, 'field', async original => {
    await visible('[data-note="field-1"]');
    await page.click('[data-note="field-1"]');
    await page.keyboard.press('g');
    await visible('#inspector .agent-form');
    const offset = original.indexOf('Pending');
    const scope = await page.$eval('.agent-scope', n => n.textContent);
    assert.ok(scope.includes(`[${offset}, ${offset + 7})`) && scope.includes(digest(original)));
    assert.equal(await page.$eval('.agent-scope pre', n => n.textContent), 'Pending');
    await page.click('.scope-remarks summary');
    await visible('.scope-remarks p');
    const included = await page.$eval('.scope-remarks', n => n.textContent);
    assert.match(scope, /only the selected remark/);
    assert.ok(included.includes('field-1:') && !included.includes('field-3:') && !included.includes('field-2:'));
    await page.keyboard.press('Escape');
    await page.evaluate(() => pick(ui.target, null));
    await press('Ask agent');
    assert.match(await page.$eval('.agent-scope', n => n.textContent), /pending, matched remarks/);
    await page.click('.scope-remarks summary');
    await visible('.scope-remarks p');
    const passage = await page.$eval('.scope-remarks', n => n.textContent);
    assert.ok(passage.includes('field-1:') && passage.includes('field-3:') && !passage.includes('field-2:'));
    await page.keyboard.press('Escape');
    if (await page.$eval('.phone-tabs', n => n.checkVisibility())) await page.click('.phone-tabs [data-tab="queue"]');
    await page.click('[data-note="field-1"]');
    await press('Ask agent');
    await fits('#inspector');
    await page.select('[aria-label="Agent task"]', 'explain');
    await replace('#inspector textarea', 'é'.repeat(8193));
    await control('Enter');
    assert.ok(await page.$eval('#inspector textarea', n => !n.validity.valid));
    await replace('#inspector textarea', 'Check the date');
    await control('s');
    await press('Review request');
    assert.deepEqual(actions, []);
    await press('Send request');
    await visible('.response h3:focus');
    assert.equal(actions.length, 1);
    assert.equal(actions[0].remark, 'field-1');
    assert.equal(actions[0].task, 'explain');
    assert.notEqual(actions[0].target, 'document');
    assert.equal(await page.$eval('.answer-source pre', n => n.textContent), 'Pending');
    assert.equal(await page.$('.response .diff'), null);
    await press('Ask again');
    assert.equal(await page.$eval('#inspector textarea', n => n.value), 'Check the date');
    assert.equal(actions.length, 1);
    await page.keyboard.press('Escape');
    await press('Undo');
    await page.waitForFunction(() => !document.querySelector('.response') && !busy);
    await press('Whole document');
    await press('Ask agent');
    assert.match(await page.$eval('.agent-scope', n => n.textContent), /include no remarks/);
    await page.click('.scope-remarks summary');
    await visible('.scope-remarks p');
    assert.equal(await page.$eval('.scope-remarks p', n => n.textContent), 'No matching remarks.');
    await press('Redo');
    await page.waitForFunction(() => !busy && !view.redo);
    await replace('#inspector textarea', 'Do not send on another revision');
    await control('Enter');
    await visible('.agent-error');
    assert.deepEqual(actions.map(a => a.type), ['ask', 'undo', 'redo']);
  });
  // The next navigation discards the synthetic working cache only.
  page.once('dialog', d => d.accept());
  actions.length = 0;
  await session(page, binary, python, 'argument', async original => {
    await visible('.case-index summary');
    await page.click('.case-index summary');
    await page.click('.case-index [data-case-id="C"]');
    await visible('.argument-properties[data-selection="C"] .case-binding');
    assert.ok((await page.$eval('.case-binding', n => n.textContent)).includes(digest('limits')));
    await press('Ask agent');
    const scope = await page.$eval('.argument-properties .agent-scope', n => n.textContent);
    assert.match(scope, /Entire case, revision 1/);
    assert.ok(scope.includes(digest(original)));
    await fits('.argument-properties');
    await replace('.argument-properties textarea', 'Stale');
    await control('Enter');
    await visible('.argument-notice:not(:empty)');
    assert.equal(await page.$eval('.argument-properties textarea', n => n.value), 'Stale');
    assert.equal(await page.$('.preview-heading'), null);
    await replace('.argument-properties textarea', 'Add');
    await control('Enter');
    await visible('.preview-heading:focus');
    assert.deepEqual(actions.map(a => a.type), ['ask_argument', 'ask_argument']);
    assert.ok(!('target' in actions[1]) && !('changes' in actions[1]));
    assert.ok((await page.$eval('.argument-properties ol', n => n.textContent)).includes('Gacp'));
    assert.equal(await page.$$eval('.case-comparison summary', nodes => nodes.length), 2);
    await fits('.argument-properties');
    await press('Dismiss');
    await visible('.argument-properties .case-selection');
    assert.equal(await page.evaluate(() => view.argument.sha256), 'sha256:' + digest(original));
    await press('Challenge');
    const inputs = '.argument-properties form input';
    const fields = await page.$$(inputs);
    await fields[0].type('G2');
    await fields[1].type('X');
    await replace('.argument-properties textarea', 'Does the cited interval cover startup?');
    await control('Enter');
    await visible('.preview-heading');
    const change = actions.at(-1).changes[0];
    assert.equal(change.parent, 'C');
    assert.equal(change.relation, 'challenges');
    await press('Apply changes');
    await visible('.case-challenges [data-case-id="X"]');
    await page.click('.case-challenges [data-case-id="X"]');
    await visible('.argument-properties[data-selection="X"]');
    assert.match(await page.$eval('.case-challenges', n => n.textContent), /G2 challenges C/);
    await press('Undo');
    await page.waitForFunction(() => !busy && view.argument.case.revision.number === 1);
    assert.equal(await page.$('.case-challenges'), null);
  });
  assert.deepEqual(errors, []);
}
