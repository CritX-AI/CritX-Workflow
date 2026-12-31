// Usage: node ci/manual-browser.mjs MANUAL_URL CAPTURE_DIRECTORY
import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {mkdir, readFile} from 'node:fs/promises';
import {join, resolve} from 'node:path';
import {pathToFileURL} from 'node:url';
import {test} from 'node:test';
import * as examples from '../crates/critx-regen/tests/projects.browser.mjs';
import {reviewExample} from '../crates/critx-regen/tests/review-example.browser.mjs';

const [base, out] = process.argv.slice(2);
if (!process.env.PLAYWRIGHT_MODULE) throw new Error('Set PLAYWRIGHT_MODULE to the pinned playwright-core index.mjs.');
const module = pathToFileURL(resolve(process.env.PLAYWRIGHT_MODULE));
const pkg = JSON.parse(await readFile(new URL('package.json', module), 'utf8'));
if (pkg.name !== 'playwright-core' || pkg.version !== '1.62.1') throw new Error('Use playwright-core 1.62.1.');
const {chromium, firefox} = await import(module.href);
const engines = [[chromium, {executablePath: '/usr/bin/chromium'}],
  [firefox, {channel: 'moz-firefox', executablePath: '/usr/bin/firefox',
    firefoxUserPrefs: {'ui.prefersReducedMotion': 1}}]];
console.log(`${pkg.name} ${pkg.version}; Node ${process.version}`);
for (const [, {executablePath}] of engines) console.log(execFileSync(executablePath, ['--version'], {encoding: 'utf8'}).trim());
const origin = new URL(base).origin;
for (const [engine, options] of engines) {
  test(engine.name(), async t => {
    const browser = await engine.launch(options);
    t.after(() => browser.close());
    const captures = join(out, engine.name());
    await mkdir(captures, {recursive: true});
    const walk = (name, fn, instance = browser, contextOptions = {}) => t.test(name, async () => {
      const context = await instance.newContext({...contextOptions, reducedMotion: 'reduce', serviceWorkers: 'block'});
      const outside = [];
      let failure;
      try {
        // Stock Firefox's BiDi backend can still load scripts in a context
        // created with javaScriptEnabled=false. Exercise the static document
        // with scripting disabled at the HTTP boundary too.
        if (contextOptions.javaScriptEnabled === false) {
          await context.route(url => url.origin === origin && url.pathname.endsWith('.js'), route => route.abort());
        }
        await context.route(url => url.origin !== origin, route => {
          outside.push(route.request().url());
          return route.abort();
        });
        await fn(await context.newPage());
      } catch (error) {
        failure = error;
      } finally {
        await context.close();
      }
      if (outside.length) {
        const message = `Requests outside ${origin}: ${outside.join(', ')}`;
        if (failure) throw new Error(`${failure.message}\n${message}`, {cause: failure});
        throw new Error(message);
      }
      if (failure) throw failure;
    });
    const url = path => new URL(`${path}/index.html`, base).href;
    const deferredControls = url => url.origin === origin && url.pathname.endsWith('/workflow.js');
    for (const width of [1440, 390]) {
      await walk(`guide routes ${width}`, async p => {
        await p.setViewportSize({width, height: 844});
        const home = new URL('index.html', base).href;
        for (const id of ['new-project', 'existing-project']) {
          await p.goto(home);
          await p.locator(`article a[href$="#${id}"]`).click();
          await p.waitForURL(`${url('getting-started')}#${id}`);
          assert.ok(await p.locator(`h2#${id}`).isVisible());
        }
        const guide = p.locator('.workflow-nav');
        if (!await guide.evaluate(el => el.open)) await guide.locator('summary').click();
        const families = guide.locator('section').filter({has: p.locator('a[href$="examples/index.html"]')});
        assert.deepEqual(await families.getByRole('link').evaluateAll(links => links.map(a => a.href)),
          [url('examples'), url('integrations')]);
        await families.getByRole('link').first().click();
        await p.locator('.doc-projects a[href$="/satellite/index.html"]').click();
        await p.locator('article a[href$="demo/index.html"]').click();
        await p.waitForURL(url('demo'));
        await p.locator('.doc-pager a').click();
        await p.waitForURL(url('examples'));
        await p.locator('.doc-pager [rel=next]').click();
        await p.waitForURL(url('integrations'));
        await p.locator('.doc-pager [rel=prev]').click();
        await p.waitForURL(url('examples'));
      });
      await walk(`review ${width}`, p => reviewExample(p, url('review-example'), captures, width));
    }
    for (const project of ['satellite', 'automotive', 'medical', 'amr', 'isolette', 'cfs-monitor', 'fprime-health', 'score-delivery']) {
      const projectUrl = url(`examples/${project}`);
      if (['satellite', 'automotive', 'medical', 'amr'].includes(project)) {
        for (const width of [1440, 390]) {
          await walk(`${project} story ${width}`, p => examples.incidentStory(p, projectUrl, project, width, captures));
        }
      }
      await walk(`${project} source trace`, p => examples.projectSources(p, projectUrl, project, 360, true, captures));
      if (project === 'satellite' || project === 'fprime-health') {
        await walk(`${project} static sources`, p => examples.projectSources(p, projectUrl, project, 320, false, captures),
          browser, {javaScriptEnabled: false});
      }
      await walk(`${project} arrival`, p => examples.requirementsChainArrival(p, projectUrl));
      for (const [width, height] of [[1440, 900], [390, 844], [360, 640]]) {
        await walk(`${project} coverage ${width}`, p => examples.requirementsChainCoverage(p, projectUrl, {width, height}));
      }
    }
    for (const scheme of ['light', 'dark']) {
      // Stock Firefox BiDi needs separate device profiles; only Chromium exercises a live change.
      const instance = engine === firefox ? await engine.launch({...options, firefoxUserPrefs: {
        ...options.firefoxUserPrefs, 'layout.css.prefers-color-scheme.content-override': scheme === 'light' ? 1 : 0,
      }}) : browser;
      try {
        await walk(`reading options on a ${scheme} device`, async p => {
          for (const address of [new URL('index.html', base).href, url('examples/isolette')]) {
            await p.goto(address);
            assert.equal(await p.evaluate(() => matchMedia('(prefers-color-scheme: light)').matches), scheme === 'light');
            const root = p.locator('html');
            const select = p.locator('[data-reading-theme]');
            const check = async theme => {
              assert.equal(await root.getAttribute('data-theme'), theme);
              const mark = p.getByRole('link', {name: 'CritX.AI home'}).locator('img:visible');
              const source = await mark.evaluate(async img => {
                await img.decode();
                return new URL(img.currentSrc).pathname;
              });
              assert.ok(source.endsWith(`/identity/${theme === 'light' ? 'r1-paper' : 'r1'}.svg`), source);
            };
            await check('dark');
            for (const choice of ['light', 'dark', 'system']) {
              await p.locator('[data-reading-controls] summary').click();
              await select.selectOption(choice);
              const expected = choice === 'system' ? scheme : choice;
              await check(expected);
              // Withhold the deferred controls: only the head script can set this frame.
              await p.route(deferredControls, route => route.abort());
              await p.reload();
              await check(expected);
              assert.equal(await root.evaluate(el => el.classList.contains('dark')), expected === 'dark');
              await p.unroute(deferredControls);
              await p.reload();
              assert.equal(await select.inputValue(), choice);
            }
            if (engine === chromium) {
              const next = scheme === 'light' ? 'dark' : 'light';
              await p.emulateMedia({colorScheme: next});
              await p.waitForFunction(theme => document.documentElement.dataset.theme === theme, next);
              await check(next);
              await p.emulateMedia({colorScheme: scheme});
            }
            // Start the next template with the same reader-visible defaults.
            await p.locator('[data-reading-controls] summary').click();
            await p.locator('[data-reading-reset]').click();
          }
        }, instance, engine === chromium ? {colorScheme: scheme} : {});
      } finally {
        if (instance !== browser) await instance.close();
      }
    }
  });
}
