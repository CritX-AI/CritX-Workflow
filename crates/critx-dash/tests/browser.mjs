const { chromium } = await import(
  process.env.PLAYWRIGHT_MODULE || "playwright"
);
import { spawn } from "node:child_process";
import { once } from "node:events";
import { createInterface } from "node:readline";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { createHash } from "node:crypto";
import { join } from "node:path";
import assert from "node:assert/strict";
const [binary, d] = process.argv.slice(2), root = join(d, "view-objects");
mkdirSync(join(root, "lifecycle"), { recursive: true });
const body = readFileSync(
  "crates/critx-runners/catalog/fixtures/sample/.critx/installed/profiles/quick/1.0.0.json",
);
const sha = createHash("sha256").update(body).digest("hex");
writeFileSync(join(root, "lifecycle", sha + ".json"), body);
writeFileSync(
  join(d, "refs.json"),
  JSON.stringify([{
    key: "quick.json",
    byte_len: body.length,
    sha256: sha,
    format: "critx.profile/1",
  }]),
);
const server = spawn(binary, [root, join(d, "refs.json"), "--example-round"]);
const done = once(server, "close");
let browser;
const rows = [];
try {
  const [url] = await once(createInterface({ input: server.stdout }), "line");
  browser = await chromium.launch({
    executablePath: process.env.CHROMIUM,
    headless: true,
    args: ["--no-sandbox"],
  });
  for (const width of [1366, 390]) {
    const page = await browser.newPage({
      viewport: { width, height: width === 390 ? 844 : 900 },
      reducedMotion: "reduce",
    });
    const errors = [];
    page.on("pageerror", (e) => errors.push(String(e)));
    await page.goto(url);
    await page.getByRole("button", { name: "View required cells" }).waitFor();
    const boxes = () =>
      page.evaluate(() =>
        Object.fromEntries(
          ["title", "status", "index", "inspector"].map((id) => {
            const r = document.getElementById(id).getBoundingClientRect();
            return [id, [r.x, r.y + scrollY, r.width, r.height]];
          }),
        )
      );
    async function interaction(name, action, expect) {
      const before = await boxes();
      await action();
      await expect();
      const after = await boxes();
      if (width < 700) {
        // On a phone the page scrolls as a whole: the list and the inspector grow with their
        // content, and only the header and the status keep their place.
        for (const id of ["index", "inspector"]) {
          after[id] = [after[id][0], after[id][2]];
          before[id] = [before[id][0], before[id][2]];
        }
      }
      assert.deepEqual(after, before, name);
      assert.equal(
        await page.evaluate(() =>
          document.documentElement.scrollWidth <= innerWidth
        ),
        true,
      );
      rows.push({ width, name, before, after });
    }
    await interaction(
      "select record",
      async () => {
        const requested = Promise.withResolvers(),
          resume = Promise.withResolvers();
        await page.route("**/api/records/**", async (route) => {
          requested.resolve();
          await resume.promise;
          await route.continue();
        }, { times: 1 });
        await page.getByRole("button", { name: "quick record" }).click();
        await requested.promise;
        try {
          assert.equal(
            await page.locator("#selected").textContent(),
            "example-round",
          );
          assert.equal(
            await page.locator("#detail button").textContent(),
            "View required cells",
          );
        } finally {
          resume.resolve();
        }
      },
      () => page.getByText("SHA-256", { exact: true }).waitFor(),
    );
    await interaction(
      "filter",
      () => page.locator("#filter").fill("round"),
      () => page.getByRole("button", { name: "View required cells" }).waitFor(),
    );
    await interaction(
      "open round",
      () => page.getByRole("button", { name: "View required cells" }).click(),
      () => page.getByText("Attempt history and evidence").waitFor(),
    );
    const historyButton = page.getByText("Attempt history and evidence", {
      exact: true,
    });
    await interaction(
      "expand history by keyboard",
      () => historyButton.press("Enter"),
      () => page.getByText("Stop observed", { exact: true }).waitFor(),
    );
    await interaction(
      "close history",
      () => historyButton.press("Enter"),
      () =>
        page.getByText("Stop observed", { exact: true }).waitFor({
          state: "hidden",
        }),
    );
    await interaction(
      "select deferred cell",
      () => page.getByRole("button", { name: "mac deferred" }).click(),
      () =>
        page.getByText("Native host unavailable", { exact: true }).waitFor(),
    );
    await interaction(
      "inspect plan binding",
      () => page.getByText("Plan binding", { exact: true }).click(),
      () => page.locator("#detail details[open] code").waitFor(),
    );
    await interaction(
      "close plan binding",
      () => page.getByText("Plan binding", { exact: true }).click(),
      () =>
        page.locator("#detail details[open] code").waitFor({ state: "hidden" }),
    );
    await interaction(
      "refresh",
      () => page.getByRole("button", { name: "Refresh" }).click(),
      () => page.waitForLoadState("networkidle"),
    );
    const visible = await page.evaluate(() => {
      const inspector = document.querySelector("#inspector")
          .getBoundingClientRect(),
        heading = document.querySelector("#selected").getBoundingClientRect(),
        list = document.querySelector("#index").getBoundingClientRect();
      return heading.top >= inspector.top &&
        heading.bottom <= inspector.bottom &&
        (innerWidth > 700 || list.bottom <= inspector.top + 1);
    });
    assert.equal(visible, true, "selected heading stays in its pane");
    const population = await page.locator("#rows").evaluate((list) => {
      const bounds = list.getBoundingClientRect();
      const buttons = [...list.querySelectorAll("button")];
      return {
        total: buttons.length,
        height: bounds.height,
        fullyVisible: buttons.filter((b) => {
          const r = b.getBoundingClientRect();
          return r.top >= Math.max(bounds.top, 0) && r.bottom <= Math.min(bounds.bottom, innerHeight);
        }).length,
      };
    });
    assert.ok(population.total >= 30 && population.fullyVisible >= 4, JSON.stringify(population));
    assert.equal(await page.locator("#list-title").textContent(), "Required cells");
    assert.match(await page.locator("#status").textContent(), /\d+ failed/);
    rows.at(-1).population = population;
    await page.screenshot({ path: join(d, `dash-${width}.png`) });
    await page.getByRole("button", { name: "linux running", exact: true }).click();
    assert.equal(
      await page.locator("#detail").evaluate((n) => n.scrollTop),
      0,
      "new selection starts at its heading",
    );
    await interaction(
      "return to workspace",
      () =>
        page.getByRole("button", { name: "Workspace", exact: true }).click(),
      () => page.getByRole("button", { name: "View required cells" }).waitFor(),
    );
    assert.deepEqual(errors, []);
    await page.close();
  }
  for (
    const path of ["engine/action", "engine/reconcile", "requests/reconcile"]
  ) {
    assert.equal(
      (await fetch(url + "__regen/dash/v1/" + path, { method: "POST" })).status,
      404,
    );
  }
  writeFileSync(join(d, "layout.json"), JSON.stringify(rows, null, 2));
  console.log(
    browser.version(),
    rows.length,
    "unchanged before/after measurements; three POSTs returned 404",
  );
} finally {
  try {
    await browser?.close();
  } finally {
    server.kill("SIGTERM");
    await done;
  }
}
