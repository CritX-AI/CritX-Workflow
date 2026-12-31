#!/usr/bin/env node
// Explicit trusted local source import. Creates a fresh candidate, never edits a source tree.
import { readFile, writeFile, mkdir, mkdtemp, rm, realpath, lstat } from 'node:fs/promises';
import { dirname, resolve, join, relative, isAbsolute } from 'node:path';
import { pathToFileURL } from 'node:url';
import { tmpdir } from 'node:os';
import { createHash } from 'node:crypto';

const usage = 'Usage: node tools/import-review-ui.mjs --regen-root REGEN --site-root SITE --assistance FILE --output NEW_DIRECTORY';
const flags = new Map(), args = process.argv.slice(2);
for (let i = 0; i < args.length; i += 2) {
  if (!['--regen-root', '--site-root', '--assistance', '--output'].includes(args[i]) || !args[i + 1] || flags.has(args[i])) throw new Error(usage);
  flags.set(args[i], resolve(args[i + 1]));
}
if (flags.size !== 4) throw new Error(usage);
const regen = await realpath(flags.get('--regen-root')), site = await realpath(flags.get('--site-root'));
const assistancePath = flags.get('--assistance');
if (!(await lstat(assistancePath)).isFile()) throw new Error('Explicit regular assistance source required');
const output = join(await realpath(dirname(flags.get('--output'))), flags.get('--output').split('/').at(-1));
const inside = (root, path) => { const part = relative(root, path); return part === '' || (!isAbsolute(part) && part !== '..' && !part.startsWith('../')); };
if ([regen, site, dirname(await realpath(assistancePath))].some(root => inside(root, output))) throw new Error('Candidate output must be outside the selected source roots');
// Importing this helper executes the caller-selected trusted ReGen source.
const helperPath = 'examples/logo-studio/brand-pack.mjs';
const helperBytes = await readFile(join(regen, helperPath));
const { assembleBrand, inlineTheme } = await import(pathToFileURL(join(regen, helperPath)).href);
const staging = await mkdtemp(join(tmpdir(), 'critx-review-brand-'));
const hash = bytes => createHash('sha256').update(bytes).digest('hex');
try {
  const brand = await assembleBrand(site, staging), assets = new Map();
  assets.set('theme.css', Buffer.from(await inlineTheme(staging)));
  for (const release of ['hephaestus', 'ares-inverse']) {
    for (const variant of ['animated', 'static', 'mono']) {
      const name = `${release}-${variant}.svg`;
      assets.set(name, await readFile(join(staging, name)));
    }
  }
  const viewPath = 'crates/regen-dev/browser/view-tailoring.mjs', viewSource = await readFile(join(regen, viewPath), 'utf8');
  const exported = 'export function mountViewTailoring';
  if (viewSource.split(exported).length !== 2 || /\bimport\s/.test(viewSource)) throw new Error('Shared view interface changed; review its explicit classic projection');
  assets.set('view-tailoring.js', Buffer.from(`/* ReGen Apache-2.0 shared view projection; source binding in manifest.json. */\nglobalThis.CritxView=(()=>{\n${viewSource.replace(exported, 'function mountViewTailoring')}\nreturn {mountViewTailoring};\n})();\n`));
  const notices = await readFile(join(staging, 'NOTICE.txt'), 'utf8');
  assets.set('NOTICE.txt', Buffer.from(`${notices}\nReGen view-tailoring: Apache-2.0, exact caller-selected source projection.\nThe R1 and release artwork is owner-supplied identity material. No artwork or trademark rights are granted.\nFonts are embedded without modification and retain the complete included SIL OFL licenses.\n`));
  for (const [source, dest] of [['fonts/space-grotesk-OFL.txt', 'licenses/space-grotesk-OFL.txt'], ['fonts/exo-2-OFL.txt', 'licenses/exo-2-OFL.txt'], ['licenses/basecoat-LICENSE.md', 'licenses/basecoat-LICENSE.md'], ['licenses/tailwindcss-LICENSE.txt', 'licenses/tailwindcss-LICENSE.txt'], ['licenses/postcss-LICENSE.txt', 'licenses/postcss-LICENSE.txt'], ['licenses/basecoat-provenance.json', 'licenses/basecoat-provenance.json']]) assets.set(dest, await readFile(join(staging, source)));
  assets.set('licenses/regen-Apache-2.0.txt', await readFile(join(regen, 'LICENSE')));
  const assistance = await readFile(assistancePath);
  assets.set('assistance.js', assistance);
  const manifest = { format: 'critx-review-ui-snapshot/2', sources: { brand: 'explicit trusted site root', regen: 'explicit trusted ReGen root', helper: { path: helperPath, sha256: hash(helperBytes) }, view: { path: viewPath, sha256: hash(viewSource) }, assistance: { selection: 'explicit trusted file', sha256: hash(assistance) } }, brand, outputs: [...assets].map(([path, bytes]) => ({ path, bytes: bytes.length, sha256: hash(bytes) })), authority: 'unsigned local candidate; no source mutation, publication or deployment' };
  await mkdir(output); // Fresh output only; a failed partial candidate is retained for diagnosis.
  for (const [name, bytes] of assets) {
    await mkdir(dirname(join(output, name)), { recursive: true });
    await writeFile(join(output, name), bytes, { flag: 'wx' });
  }
  await writeFile(join(output, 'manifest.json'), JSON.stringify(manifest, null, 2) + '\n', { flag: 'wx' });
  console.log(JSON.stringify({ format: manifest.format, files: assets.size, status: 'fresh_candidate_created' }));
} finally {
  await rm(staging, { recursive: true, force: true });
}
