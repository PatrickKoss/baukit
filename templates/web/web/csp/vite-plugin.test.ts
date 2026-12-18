import { mkdtemp, readFile, readdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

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

async function builtScripts(): Promise<string> {
  const root = await mkdtemp(join(tmpdir(), 'csp-preload-'));
  directories.push(root);
  await Promise.all(
    Object.entries(APP_FILES).map(([name, source]) => writeFile(join(root, name), source)),
  );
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
