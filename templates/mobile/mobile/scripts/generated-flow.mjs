import { readFile, writeFile } from 'node:fs/promises';

/** Writes the generated Maestro flow to `file`. With `check`, fails with `stale` when it differs. */
export async function writeOrCheckFlow({ file, flow, check, stale }) {
  if (!check) {
    await writeFile(file, flow, 'utf8');
    return;
  }
  const committed = await readFile(file, 'utf8').catch(() => '');
  if (committed === flow) return;
  console.error(stale);
  process.exitCode = 1;
}
