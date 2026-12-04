import { readdir, readFile, writeFile } from 'node:fs/promises';
import { join, relative, sep } from 'node:path';

import { inlineScripts, scriptReferences } from '@baukit/csp';
import { isRecord, isString } from '@baukit/type-guards';

import { scriptIntegrity } from './vite-plugin.ts';

/**
 * The committed inventory: every script the build emits, by stable name, with its purpose and its
 * integrity when `pnpm run scripts:inventory` last ran.
 */
export const INVENTORY_FILE = 'csp/script-inventory.json';
/** The exact scripts of one build, written next to the app as release evidence. */
export const BUILT_INVENTORY_FILE = 'script-inventory.json';

const SCRIPT_FILE = /\.m?js$/u;
const HASHED_ASSET = /^(assets\/.+)-[A-Za-z0-9_-]{8}(\.m?js)$/u;

export interface InventoryEntry {
  readonly purpose: string;
  readonly integrity?: string;
}

export type Inventory = Readonly<Record<string, InventoryEntry>>;

export interface EmittedScript {
  readonly name: string;
  readonly file: string;
  readonly integrity: string;
}

export interface InventoryResult {
  /** Emitted scripts the inventory does not list with a purpose. */
  readonly unlisted: readonly string[];
  /** Inventory entries the build did not emit. */
  readonly unused: readonly string[];
  /** Scripts whose content changed since the inventory was generated. */
  readonly changed: readonly string[];
}

/** The name a script keeps across builds: Vite's content hash is dropped from `assets/` files. */
export function stableName(file: string): string {
  const match = HASHED_ASSET.exec(file);
  return match === null ? file : `${match[1] ?? ''}${match[2] ?? ''}`;
}

function isInventoryEntry(value: unknown): value is InventoryEntry {
  if (!isRecord(value)) {
    return false;
  }
  const { purpose, integrity } = value;
  return isString(purpose) && (integrity === undefined || isString(integrity));
}

function isInventory(value: unknown): value is Inventory {
  return isRecord(value) && Object.values(value).every(isInventoryEntry);
}

/** Parses the committed inventory, `{ "scripts": { "<name>": { "purpose", "integrity" } } }`. */
export function parseInventory(text: string): Inventory {
  const parsed: unknown = JSON.parse(text);
  const scripts = isRecord(parsed) ? parsed['scripts'] : undefined;
  if (!isInventory(scripts)) {
    throw new Error(`${INVENTORY_FILE} must map each script name to its purpose under "scripts"`);
  }
  return scripts;
}

async function filesUnder(directory: string): Promise<string[]> {
  const entries = await readdir(directory, { recursive: true, withFileTypes: true });
  return entries
    .filter((entry) => entry.isFile())
    .map((entry) => relative(directory, join(entry.parentPath, entry.name)).split(sep).join('/'))
    .sort();
}

/** Gives scripts that share a stable name their own entries: `assets/index.js`, `assets/index.js#2`. */
function numberRepeats(scripts: readonly EmittedScript[]): EmittedScript[] {
  const seen = new Map<string, number>();
  return scripts.map((script) => {
    const count = (seen.get(script.name) ?? 0) + 1;
    seen.set(script.name, count);
    return count === 1 ? script : { ...script, name: `${script.name}#${String(count)}` };
  });
}

/** Every script file and inline script in a build. */
export async function emittedScripts(outDir: string): Promise<EmittedScript[]> {
  const files = await filesUnder(outDir);
  const external = await Promise.all(
    files
      .filter((file) => SCRIPT_FILE.test(file))
      .map(async (file) => ({
        name: stableName(file),
        file,
        integrity: scriptIntegrity(await readFile(join(outDir, file))),
      })),
  );
  const pages = await Promise.all(
    files
      .filter((file) => file.endsWith('.html'))
      .map(async (file) =>
        inlineScripts(await readFile(join(outDir, file), 'utf8')).map((script, index) => ({
          name: `${file}#inline-${String(index + 1)}`,
          file,
          integrity: scriptIntegrity(script),
        })),
      ),
  );
  return [...numberRepeats(external), ...pages.flat()];
}

/** Matches what the build emitted against the committed inventory. */
export function compareInventory(
  scripts: readonly EmittedScript[],
  inventory: Inventory,
): InventoryResult {
  const listed = new Map(Object.entries(inventory));
  const names = new Set(scripts.map((script) => script.name));
  return {
    unlisted: scripts
      .filter((script) => (listed.get(script.name)?.purpose.trim() ?? '') === '')
      .map((script) => `${script.name} (${script.file})`),
    unused: [...listed.keys()].filter((name) => !names.has(name)),
    changed: scripts
      .filter((script) => {
        const recorded = listed.get(script.name)?.integrity;
        return recorded !== undefined && recorded !== script.integrity;
      })
      .map((script) => script.name),
  };
}

/** The inventory of a build. Known scripts keep their purpose; new ones get an empty one to fill in. */
export function generateInventory(
  scripts: readonly EmittedScript[],
  inventory: Inventory,
): Inventory {
  const purposes = new Map(Object.entries(inventory).map(([name, entry]) => [name, entry.purpose]));
  return Object.fromEntries(
    scripts.map(({ name, integrity }) => [name, { purpose: purposes.get(name) ?? '', integrity }]),
  );
}

export function inventoryText(inventory: Inventory): string {
  return `${JSON.stringify({ scripts: inventory }, null, 2)}\n`;
}

/** Writes every script of this build with its purpose and integrity. */
export async function writeBuiltInventory(
  outDir: string,
  scripts: readonly EmittedScript[],
  inventory: Inventory,
): Promise<void> {
  const purposes = new Map(Object.entries(inventory));
  const body = scripts.map((script) => ({
    ...script,
    purpose: purposes.get(script.name)?.purpose ?? '',
  }));
  await writeFile(
    join(outDir, BUILT_INVENTORY_FILE),
    `${JSON.stringify({ scripts: body }, null, 2)}\n`,
  );
}

/** The `integrity` entries of a page's import map, the only inline script that is a JSON object. */
function importMapReferences(html: string): { url: string; integrity: string }[] {
  return inlineScripts(html)
    .filter((script) => script.trimStart().startsWith('{"integrity"'))
    .flatMap((script) => {
      const parsed: unknown = JSON.parse(script);
      const integrity =
        isRecord(parsed) && isRecord(parsed['integrity']) ? parsed['integrity'] : {};
      return Object.entries(integrity).flatMap(([url, value]) =>
        isString(value) ? [{ url, integrity: value }] : [],
      );
    });
}

/** Lists every script tag, preload or import map entry whose `integrity` is missing or does not match the file. */
export async function findScriptIntegrityProblems(outDir: string): Promise<string[]> {
  const files = await filesUnder(outDir);
  const findings: string[] = [];
  for (const page of files.filter((file) => file.endsWith('.html'))) {
    const html = await readFile(join(outDir, page), 'utf8');
    for (const { url, integrity } of [...scriptReferences(html), ...importMapReferences(html)]) {
      findings.push(...(await integrityProblem(outDir, page, url, integrity)));
    }
  }
  return [...new Set(findings)];
}

async function integrityProblem(
  outDir: string,
  page: string,
  url: string,
  integrity: string | undefined,
): Promise<string[]> {
  if (integrity === undefined) {
    return [`${page}: ${url} has no integrity attribute`];
  }
  if (!url.startsWith('/') || url.startsWith('//')) {
    return [];
  }
  const actual = scriptIntegrity(await readFile(join(outDir, url.split(/[?#]/u)[0] ?? url)));
  return actual === integrity
    ? []
    : [`${page}: ${url} integrity ${integrity} does not match the file (${actual})`];
}
