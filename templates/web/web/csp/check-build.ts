import { readdir, readFile, writeFile } from 'node:fs/promises';
import { join, relative } from 'node:path';

import { unhashedInlineScripts } from '@baukit/csp';
import {
  compareInventory,
  emittedScripts,
  findScriptIntegrityProblems,
  generateInventory,
  INVENTORY_FILE,
  type InventoryResult,
  inventoryText,
  parseInventory,
  writeBuiltInventory,
} from './script-inventory.ts';
import { POLICY_TEMPLATE_FILE, sha256Base64 } from './vite-plugin.ts';

async function htmlFiles(directory: string): Promise<string[]> {
  const entries = await readdir(directory, { recursive: true, withFileTypes: true });
  return entries
    .filter((entry) => entry.isFile() && entry.name.endsWith('.html'))
    .map((entry) => join(entry.parentPath, entry.name));
}

/** Lists every built HTML file with an inline script that `csp-template.txt` does not hash. */
export async function findUnhashedInlineScripts(outDir: string): Promise<string[]> {
  const policy = await readFile(join(outDir, POLICY_TEMPLATE_FILE), 'utf8');
  const findings: string[] = [];
  for (const file of await htmlFiles(outDir)) {
    const missing = unhashedInlineScripts(await readFile(file, 'utf8'), policy, sha256Base64);
    findings.push(...missing.map((source) => `${relative(outDir, file)}: ${source}`));
  }
  return findings;
}

export interface BuildCheck extends InventoryResult {
  /** Every reason the build breaks its policy, its integrity pins or the script inventory. */
  readonly findings: readonly string[];
}

/** Checks the scripts of a build and writes `script-inventory.json` next to them. */
export async function checkBuild(outDir: string, committedInventory: string): Promise<BuildCheck> {
  const inventory = parseInventory(committedInventory);
  const scripts = await emittedScripts(outDir);
  await writeBuiltInventory(outDir, scripts, inventory);
  const result = compareInventory(scripts, inventory);
  return {
    ...result,
    findings: [
      ...(await findUnhashedInlineScripts(outDir)).map(
        (finding) => `no ${POLICY_TEMPLATE_FILE} hash: ${finding}`,
      ),
      ...(await findScriptIntegrityProblems(outDir)),
      ...result.unlisted.map((script) => `no purpose in ${INVENTORY_FILE}: ${script}`),
    ],
  };
}

async function updateInventory(outDir: string): Promise<void> {
  const inventory = parseInventory(await readFile(INVENTORY_FILE, 'utf8'));
  await writeFile(
    INVENTORY_FILE,
    inventoryText(generateInventory(await emittedScripts(outDir), inventory)),
  );
}

if (import.meta.main) {
  const [outDir = 'dist', mode] = process.argv.slice(2);
  if (mode === '--write') {
    await updateInventory(outDir);
  }
  const { findings, unused, changed } = await checkBuild(
    outDir,
    await readFile(INVENTORY_FILE, 'utf8'),
  );
  if (unused.length > 0) {
    process.stdout.write(
      `${INVENTORY_FILE} lists scripts this build did not emit: ${unused.join(', ')}\n`,
    );
  }
  if (changed.length > 0) {
    process.stdout.write(`Changed since ${INVENTORY_FILE} was generated: ${changed.join(', ')}\n`);
  }
  if (findings.length > 0) {
    process.stderr.write(
      `The scripts in ${outDir} fail the build check:\n${findings.join('\n')}\n`,
    );
    process.exitCode = 1;
  } else {
    process.stdout.write(`Every script in ${outDir} is pinned and listed in ${INVENTORY_FILE}.\n`);
  }
}
