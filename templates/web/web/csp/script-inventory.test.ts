import { mkdtemp, mkdir, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

import { afterEach, describe, expect, it } from 'vitest';

import { contentSecurityPolicyTemplate, policySlot } from '@baukit/csp';
import { checkBuild } from './check-build.ts';
import {
  BUILT_INVENTORY_FILE,
  emittedScripts,
  generateInventory,
  inventoryText,
  parseInventory,
  stableName,
} from './script-inventory.ts';
import {
  builtPolicyTemplate,
  pinScripts,
  POLICY_TEMPLATE_FILE,
  scriptHashSources,
  scriptIntegrity,
} from './vite-plugin.ts';

const directories: string[] = [];
const ENTRY = 'assets/index-Ab3_x-9Z.js';
const LAZY = 'assets/bootstrap-Qq12Rr34.js';
const ENTRY_CODE = 'import("./bootstrap-Qq12Rr34.js");';
const LAZY_CODE = 'export const renderApp = () => {};';
const PAGE = `<!doctype html><html><head><script type="module" crossorigin src="/${ENTRY}"></script></head></html>`;
const INVENTORY = JSON.stringify({
  scripts: {
    'assets/index.js': { purpose: 'Entry module.' },
    'assets/bootstrap.js': { purpose: 'The app.' },
    'index.html#inline-1': { purpose: 'Integrity import map.' },
  },
});

function integrityMap(): Record<string, string> {
  return { [`/${ENTRY}`]: scriptIntegrity(ENTRY_CODE), [`/${LAZY}`]: scriptIntegrity(LAZY_CODE) };
}

async function builtApp(files: Record<string, string>): Promise<string> {
  const outDir = await mkdtemp(join(tmpdir(), 'script-inventory-'));
  directories.push(outDir);
  for (const [name, text] of Object.entries(files)) {
    await mkdir(join(outDir, name, '..'), { recursive: true });
    await writeFile(join(outDir, name), text);
  }
  const page = files['index.html'] ?? '';
  const policy = contentSecurityPolicyTemplate({
    styles: 'files',
    origins: { api: policySlot('API_URL') },
    scriptHashes: scriptHashSources(page),
  });
  await writeFile(join(outDir, POLICY_TEMPLATE_FILE), `${policy}\n`);
  return outDir;
}

function pinnedBuild(extra: Record<string, string> = {}): Promise<string> {
  return builtApp({
    'index.html': pinScripts(PAGE, integrityMap()),
    [ENTRY]: ENTRY_CODE,
    [LAZY]: LAZY_CODE,
    ...extra,
  });
}

afterEach(async () => {
  await Promise.all(directories.splice(0).map((directory) => rm(directory, { recursive: true })));
});

describe('script inventory', () => {
  it('drops only the Vite content hash from asset names', () => {
    expect(stableName(ENTRY)).toBe('assets/index.js');
    expect(stableName('assets/vendor-chunk-AAAAAAAA.mjs')).toBe('assets/vendor-chunk.mjs');
    expect(stableName('baukit-pwa-worker.js')).toBe('baukit-pwa-worker.js');
    expect(stableName('assets/short-abc.js')).toBe('assets/short-abc.js');
  });

  it('passes a pinned build whose scripts the inventory lists, and writes their integrity', async () => {
    const outDir = await pinnedBuild();

    const result = await checkBuild(outDir, INVENTORY);

    expect(result).toEqual({ findings: [], unlisted: [], unused: [], changed: [] });
    const built = JSON.parse(await readFile(join(outDir, BUILT_INVENTORY_FILE), 'utf8')) as {
      scripts: { name: string; file: string; integrity: string; purpose: string }[];
    };
    expect(built.scripts.find((script) => script.file === ENTRY)).toEqual({
      name: 'assets/index.js',
      file: ENTRY,
      integrity: scriptIntegrity(ENTRY_CODE),
      purpose: 'Entry module.',
    });
    expect(built.scripts.map((script) => script.name).sort()).toEqual([
      'assets/bootstrap.js',
      'assets/index.js',
      'index.html#inline-1',
    ]);
  });

  it('fails when the build emits a script the inventory does not list', async () => {
    const outDir = await pinnedBuild({ 'assets/skimmer-ZZZZZZZZ.js': 'steal()', 'extra.js': 'x' });

    const { findings } = await checkBuild(outDir, INVENTORY);

    expect(findings).toEqual([
      'no purpose in csp/script-inventory.json: assets/skimmer.js (assets/skimmer-ZZZZZZZZ.js)',
      'no purpose in csp/script-inventory.json: extra.js (extra.js)',
    ]);
  });

  it('fails a second chunk that shares the base name of a listed one', async () => {
    const second = 'assets/index-Zz98Yy76.js';
    const outDir = await pinnedBuild({ [second]: 'skim();' });

    const { findings } = await checkBuild(outDir, INVENTORY);

    expect(findings).toEqual([
      `no purpose in csp/script-inventory.json: assets/index.js#2 (${second})`,
    ]);
  });

  it('reports inventory entries the build did not emit without failing', async () => {
    const outDir = await pinnedBuild();
    const inventory = JSON.stringify({
      scripts: {
        ...parseInventory(INVENTORY),
        'baukit-pwa-worker.js': { purpose: 'Service worker.' },
      },
    });

    await expect(checkBuild(outDir, inventory)).resolves.toMatchObject({
      findings: [],
      unused: ['baukit-pwa-worker.js'],
    });
  });

  it('fails a script tag without integrity and one whose file changed after the build', async () => {
    const unpinned = await builtApp({ 'index.html': PAGE, [ENTRY]: ENTRY_CODE });
    const tampered = await pinnedBuild({ [ENTRY]: 'skim()' });

    expect((await checkBuild(unpinned, INVENTORY)).findings).toEqual([
      `index.html: /${ENTRY} has no integrity attribute`,
    ]);
    expect((await checkBuild(tampered, INVENTORY)).findings).toEqual([
      `index.html: /${ENTRY} integrity ${scriptIntegrity(ENTRY_CODE)} does not match the file (${scriptIntegrity('skim()')})`,
    ]);
  });

  it('fails an import map entry whose lazy chunk changed after the build', async () => {
    const outDir = await pinnedBuild({ [LAZY]: `${LAZY_CODE}skim();` });

    const { findings } = await checkBuild(outDir, INVENTORY);

    expect(findings).toEqual([expect.stringContaining(`index.html: /${LAZY} integrity`)]);
  });

  it('fails an inline script the policy template does not hash', async () => {
    const outDir = await pinnedBuild();
    await writeFile(join(outDir, POLICY_TEMPLATE_FILE), "script-src 'self'\n");

    const { findings } = await checkBuild(outDir, INVENTORY);

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatch(/^no csp-template\.txt hash: index\.html: 'sha256-/u);
  });

  it('generates hashes, keeps purposes and leaves a new script failing until it has one', async () => {
    const outDir = await pinnedBuild({ 'extra.js': 'x' });

    const generated = generateInventory(await emittedScripts(outDir), parseInventory(INVENTORY));

    expect(generated['assets/index.js']).toEqual({
      purpose: 'Entry module.',
      integrity: scriptIntegrity(ENTRY_CODE),
    });
    expect(generated['extra.js']).toEqual({ purpose: '', integrity: scriptIntegrity('x') });
    const { findings, changed } = await checkBuild(outDir, inventoryText(generated));
    expect(findings).toEqual(['no purpose in csp/script-inventory.json: extra.js (extra.js)']);
    expect(changed).toEqual([]);
  });

  it('names scripts that changed since the inventory was generated', async () => {
    const before = generateInventory(await emittedScripts(await pinnedBuild({ 'extra.js': 'x' })), {
      ...parseInventory(INVENTORY),
      'extra.js': { purpose: 'Extra.' },
    });

    const check = await checkBuild(await pinnedBuild({ 'extra.js': 'y' }), inventoryText(before));

    expect(check).toMatchObject({ findings: [], changed: ['extra.js'] });
  });

  it('refuses a malformed inventory', () => {
    expect(() =>
      parseInventory(JSON.stringify({ scripts: { 'assets/index.js': 'text' } })),
    ).toThrow('its purpose');
    expect(() => parseInventory('[]')).toThrow('its purpose');
  });
});

describe('built policy', () => {
  const options = {
    styles: 'files',
    origins: () => ({ api: policySlot('API_URL'), analytics: policySlot('POSTHOG_HOST') }),
  } as const;

  it('uses the payment page policy when the app embeds payment fields', () => {
    const payment = { providerFrames: ['https://fields.payments.example.test'] };

    const lines = builtPolicyTemplate(
      { ...options, payment },
      'production',
      [],
      integrityMap(),
    ).split('\n');

    expect(lines).toContain('frame-src https://fields.payments.example.test');
    expect(lines).toContain("connect-src 'self' @API_URL@");
    expect(lines.find((line) => line.startsWith('script-src'))).toContain(
      `'${scriptIntegrity(LAZY_CODE)}'`,
    );
  });

  it('lets a payment page reach the sign-in vendor', () => {
    const vendor = () => ({
      api: policySlot('API_URL'),
      vendorConnect: ['https://api.vendor.example.test'],
    });
    const payment = { providerFrames: ['https://fields.payments.example.test'] };

    const template = builtPolicyTemplate(
      { styles: 'files', origins: vendor, payment },
      'production',
      [],
      integrityMap(),
    );

    expect(template).toContain("connect-src 'self' @API_URL@ https://api.vendor.example.test");
  });

  it('keeps the app policy without a payment provider and reports violations', () => {
    const lines = builtPolicyTemplate(options, 'production', [], integrityMap()).split('\n');

    expect(lines).toContain("frame-src 'none'");
    expect(lines).toContain("connect-src 'self' @API_URL@ @POSTHOG_HOST@");
    expect(lines).toContain('report-uri /csp-reports');
  });
});
