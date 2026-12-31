// Usage: node tests/release-browser.mjs RELEASE_ROUNDS_EXAMPLE OUTPUT_DIRECTORY
// Serves the release_rounds example and checks the release view in a browser at 1440 and 390 px
// in both themes: the phone's first screen order, the hosted job, no provider text, a closed
// round offering nothing, a page that scrolls as a whole, and a stale mark that every render
// keeps after a failed refresh. Writes the captures to OUTPUT_DIRECTORY.
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE || "playwright");
import { spawn } from "node:child_process";
import { once } from "node:events";
import { createInterface } from "node:readline";
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { createHash } from "node:crypto";
import assert from "node:assert/strict";

const [binary, out] = process.argv.slice(2);
mkdirSync(out, { recursive: true });
async function serve(args) {
  const server = spawn(binary, args, { stdio: ["ignore", "pipe", "inherit"] });
  const [url] = await once(createInterface({ input: server.stdout }), "line");
  return { server, url };
}
const views = [
  ["workspace", "", null],
  ["launch", "?run=launch-lab", null],
  ["launch-check", "?run=launch-lab", "checks-macos"],
  ["held-can-allow", "?run=held-can-allow", "tag"],
  ["held-not-readable", "?run=held-not-readable", "tag"],
  ["held-other-content", "?run=held-other-content", "tag"],
  ["released", "?run=released", "tag"],
  ["release-ended", "?run=release-ended", "tag"],
  ["sent-nothing", "?run=sent-nothing", "tag"],
  ["budget-used", "?run=budget-used", "tag"],
  ["provider-wait", "?run=provider-wait", "upload"],
  ["returned-upload", "?run=returned-upload", "upload"],
  ["retired", "?run=retired", "tag"],
  ["retired-held", "?run=retired-held", "tag"],
  ["hosted-failed", "?run=hosted-failed", "publish"],
  ["hosted-corrected", "?run=hosted-corrected", "publish"],
  ["private-job", "?run=private-job", "publish"],
  ["verified", "?run=verified", null],
  ["five-outcomes", "?run=five-outcomes", "after"],
  ["never-started", "?run=never-started", null],
];
const text = (page) => page.locator("body").innerText();
const ready = (page) =>
  page.waitForFunction(() =>
    !document.getElementById("status").textContent.startsWith("Reading")
  );
async function select(page, id) {
  await page.locator("#rows button", {
    has: page.locator("span", { hasText: new RegExp(`^${id}$`) }),
  }).first().click();
  await page.locator("#selected", { hasText: id }).waitFor();
}
const log = [];
const browser = await chromium.launch({
  executablePath: process.env.CHROMIUM,
  headless: true,
  args: ["--no-sandbox"],
});
let { server, url } = await serve([]);
const frozen = await serve(["--frozen-only"]);
try {
  for (const width of [1440, 390]) {
    for (const colorScheme of ["light", "dark"]) {
      const page = await browser.newPage({
        viewport: { width, height: width === 390 ? 844 : 900 },
        colorScheme,
        reducedMotion: "reduce",
      });
      const errors = [];
      page.on("pageerror", (e) => errors.push(String(e)));
      const shot = async (name) => {
        const layout = await page.evaluate(() => ({
          horizontal: document.documentElement.scrollWidth > innerWidth,
          // Nothing in the step's panel is cut off: it has no inner scroll area on a phone.
          clipped: innerWidth < 700 &&
            document.getElementById("detail").scrollHeight >
              document.getElementById("detail").clientHeight + 1,
          title: document.getElementById("title").scrollWidth >
            document.getElementById("title").clientWidth + 1,
        }));
        const file = `${name}-${width}-${colorScheme}.png`;
        await page.screenshot({ path: join(out, file), fullPage: true });
        if (width === 390 && /^(launch|held-)/.test(name)) {
          // What a phone shows before any scrolling.
          await page.evaluate(() => scrollTo(0, 0));
          await page.screenshot({ path: join(out, `${name}-${width}-${colorScheme}-first-screen.png`) });
        }
        log.push({ file, ...layout });
        assert.deepEqual(layout, { horizontal: false, clipped: false, title: false }, file);
      };
      for (const [name, query, id] of views) {
        await page.goto(url + query);
        await ready(page);
        if (id) await select(page, id);
        await shot(name);
      }
      // The phone's first screen answers in order: state, next and who, held and why, done.
      await page.goto(url + "?run=launch-lab");
      await ready(page);
      const order = await page.evaluate(() =>
        [...document.querySelectorAll("#release .round-state, #release h3")]
          .map((n) => n.textContent)
      );
      assert.equal(order[0].startsWith("Open:"), true, order[0]);
      assert.deepEqual(order.slice(1, 4), ["Next, and who does it", "Held, and why", "Done"]);
      // The hosted attempt's job is on the page, in its bounded form only.
      await page.goto(url + "?run=hosted-failed");
      await ready(page);
      await select(page, "publish");
      assert.match(await text(page), /Job\s+run-4711\/attempt-1/);
      await page.goto(url + "?run=hosted-corrected");
      await ready(page);
      await select(page, "publish");
      assert.match(await text(page), /Job\s+sha256:[0-9a-f]{64}/);
      await page.goto(url + "?run=private-job");
      await ready(page);
      await select(page, "publish");
      const shown = await text(page);
      const leaks = [["pass", "word-0451"], ["private", "-marker-7f3a"]].map((p) => p.join(""));
      for (const leak of [...leaks, "builder", "ci.example.invalid"]) {
        assert.equal(shown.includes(leak), false, leak);
      }
      // The journal keeps the provider's job address only as its digest, which the page shows.
      const address = ["https", "://builder:", "pass", "word-0451", "@ci.example.invalid/runs/4711"].join("");
      const digest = createHash("sha256").update(address).digest("hex");
      assert.match(shown, new RegExp(`Job\\s+sha256:${digest}`));
      assert.match(shown, /The provider's message is kept in private evidence; it is not shown here\./);
      // A closed round offers nothing.
      await page.goto(url + "?run=retired-held");
      await ready(page);
      await select(page, "tag");
      const closed = await page.locator("#detail").innerText();
      assert.equal(/allow/i.test(closed.replace(/Allow recorded/g, "")), false, closed);
      assert.match(closed, /The round is closed: this write stays unsettled/);
      await page.goto(frozen.url);
      await ready(page);
      await page.locator("#rows button").first().click();
      await page.locator("table").waitFor();
      await shot("frozen-only");
      assert.deepEqual(errors, []);
      await page.close();
    }
  }
  // After a failed refresh every render keeps the stale mark: the filter, a selection.
  const pages = [];
  for (const [width, colorScheme] of [[1440, "light"], [390, "dark"]]) {
    const p = await browser.newPage({ viewport: { width, height: width === 390 ? 844 : 900 }, colorScheme });
    await p.goto(url + "?run=launch-lab");
    await p.waitForFunction(() => document.getElementById("status").textContent.startsWith("Current"));
    pages.push([p, `stale-${width}-${colorScheme}`]);
  }
  server.kill("SIGTERM");
  await once(server, "close");
  for (const [p, name] of pages) {
    await p.getByRole("button", { name: "Refresh" }).click();
    await p.waitForFunction(() => document.getElementById("status").textContent.startsWith("Stale"));
    await p.locator("#filter").fill("push");
    let status = await p.locator("#status").textContent();
    assert.match(status, /^Stale: .*journal sequence \d+/, status);
    await select(p, "push-regen");
    await p.locator("#filter").fill("");
    status = await p.locator("#status").textContent();
    assert.match(status, /^Stale: .*journal sequence \d+/, status);
    await p.screenshot({ path: join(out, name + ".png"), fullPage: true });
    log.push({ file: name + ".png", status });
  }
  writeFileSync(join(out, "captures.json"), JSON.stringify(log, null, 2));
  console.log(
    browser.version(),
    log.length,
    "captures; no page error, no horizontal scroll, no clipped panel or title; stale kept after the filter",
  );
} finally {
  await browser.close();
  server.kill("SIGTERM");
  frozen.server.kill("SIGTERM");
}
