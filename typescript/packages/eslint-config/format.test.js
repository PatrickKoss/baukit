import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { after, describe, it } from 'node:test';
import { unformatted } from './format.js';

const roots = [];
const manifest = `${JSON.stringify({ scripts: { test: 'vitest' } }, undefined, 2)}\n`;

function repository(files) {
  const root = realpathSync(mkdtempSync(join(tmpdir(), 'format-')));
  roots.push(root);
  for (const [file, content] of Object.entries({ 'web/package.json': manifest, ...files })) {
    mkdirSync(dirname(join(root, file)), { recursive: true });
    writeFileSync(join(root, file), content);
  }
  execFileSync('git', ['init', '-q'], { cwd: root });
  execFileSync('git', ['add', '-A'], { cwd: root });
  return root;
}

const found = (files) => unformatted(repository(files), ['.']);

after(() => {
  for (const root of roots) rmSync(root, { recursive: true });
});

describe('unformatted', () => {
  it('accepts formatted files', async () => {
    assert.deepEqual(await found({ 'web/src/a.ts': "export const a = 'a';\n" }), []);
  });

  it('reports every file type prettier formats in an app', async () => {
    const files = {
      'web/.maestro/flow.yaml': 'a:   1\n',
      'web/README.md': '* item\n',
      'web/index.html': '<!doctype html><html><body></body></html>\n',
      'web/src/a.tsx': 'export const a = "a"\n',
      'web/src/styles.css': 'a{color:red}\n',
      'web/tsconfig.json': '{"include":["src"]}\n',
    };
    assert.deepEqual(await found(files), Object.keys(files).sort());
  });

  it('reports only code outside the apps', async () => {
    const files = {
      'scripts/a.mjs': 'a( )\n',
      'docs/a.md': '* item\n',
      'deploy/a.yaml': 'a:   1\n',
    };
    assert.deepEqual(await found(files), ['scripts/a.mjs']);
  });

  it('skips generated files', async () => {
    const files = {
      'web/pnpm-lock.yaml': 'a:   1\n',
      'web/privacy-manifest.json': '{"a":1}\n',
      'web/src/api.ts': '// @generated\nexport const a = "a"\n',
    };
    assert.deepEqual(await found(files), []);
  });

  it('ignores a .prettierignore and a config in the product', async () => {
    const files = {
      'web/.prettierignore': 'src\n',
      'web/.prettierrc.yaml': 'not-installed\n',
      'web/src/a.ts': 'export const a = "a";\n',
    };
    assert.deepEqual(await found(files), ['web/src/a.ts']);
  });

  it('fails for a path without tracked files', async () => {
    await assert.rejects(unformatted(repository({}), ['wbe']), /did not match any file/);
  });

  it('names a file prettier cannot parse', async () => {
    await assert.rejects(
      found({ 'web/src/a.ts': 'const = ;\n' }),
      /cannot parse .*web\/src\/a\.ts/,
    );
  });
});

describe('baukit-format', () => {
  it('fails on unformatted files until --write rewrites them', () => {
    const root = repository({ 'web/src/a.ts': 'export const a = "a"\n' });
    const run = (...args) =>
      spawnSync(process.execPath, [join(import.meta.dirname, 'baukit-format.js'), ...args], {
        cwd: root,
        encoding: 'utf8',
      });
    const failed = run();
    assert.equal(failed.status, 1);
    assert.match(failed.stdout, /^web\/src\/a\.ts$/m);
    assert.equal(run('--write').status, 0);
    assert.equal(readFileSync(join(root, 'web/src/a.ts'), 'utf8'), "export const a = 'a';\n");
    assert.equal(run().status, 0);
  });

  it('reads paths from the directory it runs in', () => {
    const root = repository({ 'web/src/a.ts': 'export const a = "a"\n' });
    const result = spawnSync(
      process.execPath,
      [join(import.meta.dirname, 'baukit-format.js'), 'src/a.ts'],
      { cwd: join(root, 'web'), encoding: 'utf8' },
    );
    assert.equal(result.status, 1, result.stderr);
    assert.match(result.stdout, /^web\/src\/a\.ts$/m);
  });
});
