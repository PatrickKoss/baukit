import { mkdtemp, readFile, readdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

import { afterEach, describe, expect, it } from 'vitest';
import { build } from 'vite';

import { contentSecurityPolicyPlugin } from './vite-plugin.ts';

const directories: string[] = [];

const APP_FILES: Record<string, string> = {
  'index.html':
    '<!doctype html><html><body><script type="module" src="/main.js"></script></body></html>',
  'main.js':
    "import { shared } from './shared.js';\ndocument.title = shared;\nvoid import('./route.js');\nvoid import('./other.js');\n",
  'shared.js': "export const shared = 'shared';\n",
  'route.js':
    "import { shared } from './shared.js';\nimport { helper } from './helper.js';\nexport default shared + helper;\n",
  'other.js': "import { helper } from './helper.js';\nexport default helper;\n",
  'helper.js': "export const helper = 'helper';\n",
};

async function smallApp(): Promise<string> {
  const root = await mkdtemp(join(tmpdir(), 'csp-preload-'));
  directories.push(root);
  await Promise.all(
    Object.entries(APP_FILES).map(([name, source]) => writeFile(join(root, name), source)),
  );
  return root;
}

async function builtScripts(): Promise<string> {
  const root = await smallApp();
  await build({
    root,
    logLevel: 'silent',
    configFile: false,
    plugins: [
      contentSecurityPolicyPlugin({ styles: 'files', origins: () => ({}), runtimeDefaults: {} }),
    ],
  });
  const assets = join(root, 'dist', 'assets');
  const scripts = await Promise.all(
    (await readdir(assets))
      .filter((name) => name.endsWith('.js'))
      .map((name) => readFile(join(assets, name), 'utf8')),
  );
  return scripts.join('\n');
}

afterEach(async () => {
  await Promise.all(directories.splice(0).map((directory) => rm(directory, { recursive: true })));
});

describe('module preloads', () => {
  it('leaves the preload of a lazy chunk out of the bundle, where it would lack integrity', async () => {
    const scripts = await builtScripts();

    expect(scripts).toMatch(/import\(`\.\/route-[\w-]+\.js`\)/u);
    expect(scripts).not.toContain('__vite__mapDeps');
  });
});

describe('the policy of the product', () => {
  it('allows workers from {% if context.auth_clerk %}its own files and blob URLs{% else %}its own files only{% endif %} and scripts from no blob URL', async () => {
    const root = await smallApp();
    const configFile = fileURLToPath(new URL('../vite.config.ts', import.meta.url));
    await build({ root, logLevel: 'silent', configFile });

    const policy = await readFile(join(root, 'dist', 'csp-template.txt'), 'utf8');
    const directives = policy.split('\n');
    expect(directives).toContain("worker-src 'self'{% if context.auth_clerk %} blob:{% endif %}");
    expect(directives.find((line) => line.startsWith('script-src'))).not.toContain('blob:');
  });
});
