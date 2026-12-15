import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const scripts = dirname(fileURLToPath(import.meta.url));

test('packs the built package without running its build again', async (t) => {
  const root = await mkdtemp(join(scripts, '.build-dist-test-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const rebuildMarker = join(root, 'rebuilt');
  const manifest = {
    name: '@baukit/packed-exports-test',
    version: '1.0.0',
    type: 'module',
    exports: { '.': './index.js' },
    files: ['index.js'],
    scripts: { prepare: `node -e "require('fs').writeFileSync('rebuilt', '')"` },
  };
  await writeFile(join(root, 'package.json'), JSON.stringify(manifest));
  await writeFile(join(root, 'index.js'), 'export const value = 1;\n');

  const run = spawnSync(process.execPath, [join(scripts, 'test-packed-exports.mjs')], {
    cwd: root,
    encoding: 'utf8',
  });

  assert.equal(run.status, 0, run.stderr);
  assert.match(run.stdout, /1 export\(s\) resolve under require conditions/);
  assert.equal(existsSync(rebuildMarker), false, 'packing ran the package build');
});
