// Run after changing a shipped UI asset. Leave historical input digests intact.
import { createHash } from 'node:crypto';
import { readFile, writeFile } from 'node:fs/promises';

for (const [directory, lists] of [
  ['documentation-ui/', ['files', 'derived']],
  ['review-ui/', ['outputs']],
  ['../../../resources/review-ui/', ['outputs']],
]) {
  const root = new URL(directory, import.meta.url);
  const file = new URL('manifest.json', root);
  const original = await readFile(file, 'utf8');
  const manifest = JSON.parse(original);
  for (const list of lists) {
    for (const entry of manifest[list]) {
      const bytes = await readFile(new URL(entry.path, root));
      entry.bytes = bytes.length;
      entry.sha256 = createHash('sha256').update(bytes).digest('hex');
    }
  }
  const updated = JSON.stringify(manifest, null, 2) + '\n';
  if (updated !== original) await writeFile(file, updated);
}
