import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdir, mkdtemp, readdir, rm, writeFile } from 'node:fs/promises';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const scripts = dirname(fileURLToPath(import.meta.url));

async function packageWith(t, files) {
  const root = await mkdtemp(join(scripts, '.build-dist-test-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const compilerOptions = { rootDir: 'src', outDir: 'dist', declaration: true, types: [] };
  const all = {
    'package.json': '{"type":"module"}',
    'tsconfig.json': JSON.stringify({ compilerOptions, include: ['src'] }),
    'tsconfig.cjs.json': JSON.stringify({
      extends: './tsconfig.json',
      compilerOptions: { outDir: 'dist/cjs' },
      include: ['src/index.ts'],
    }),
    'src/index.ts': 'export const value = 1;\n',
    ...files,
  };
  for (const [name, text] of Object.entries(all)) {
    await mkdir(dirname(join(root, name)), { recursive: true });
    await writeFile(join(root, name), text);
  }
  return root;
}

const build = (root, ...projects) =>
  spawnSync(process.execPath, [join(scripts, 'build-dist.mjs'), ...projects], {
    cwd: root,
    encoding: 'utf8',
  });

async function distFiles(root) {
  const entries = await readdir(join(root, 'dist'), { recursive: true, withFileTypes: true });
  return entries
    .filter((entry) => entry.isFile())
    .map((entry) => join(entry.parentPath, entry.name).slice(join(root, 'dist').length + 1))
    .sort();
}

test('a build removes the output of a deleted source', async (t) => {
  const root = await packageWith(t, {
    'dist/removed.js': '',
    'dist/cjs/removed.js': '',
    'dist/old/nested.d.ts': '',
  });
  const result = build(root, 'tsconfig.json', 'tsconfig.cjs.json');
  assert.equal(result.status, 0, result.stdout + result.stderr);
  assert.deepEqual(await distFiles(root), [
    'cjs/index.d.ts',
    'cjs/index.js',
    'index.d.ts',
    'index.js',
  ]);
});

test('a rebuild keeps the files that a later step of the build writes', async (t) => {
  const root = await packageWith(t, {
    'dist/worker.js': 'worker',
    'dist/cjs/package.json': '{}',
    'dist/removed.js': '',
  });
  const result = build(
    root,
    'tsconfig.json',
    '--keep=worker.js',
    '--keep=cjs/package.json',
    '--keep=not-built-yet.css',
  );
  assert.equal(result.status, 0, result.stdout + result.stderr);
  assert.deepEqual(await distFiles(root), [
    'cjs/package.json',
    'index.d.ts',
    'index.js',
    'worker.js',
  ]);
});

test('a build removes CommonJS output that its config no longer includes', async (t) => {
  const root = await packageWith(t, {
    'src/other.ts': 'export const other = 2;\n',
    'dist/cjs/other.js': '',
  });
  assert.equal(build(root, 'tsconfig.json', 'tsconfig.cjs.json').status, 0);
  const files = await distFiles(root);
  assert.ok(files.includes('other.js'));
  assert.ok(!files.includes('cjs/other.js'));
});

test('a type error fails the build, names the error and keeps dist', async (t) => {
  const root = await packageWith(t, {
    'src/index.ts': 'export const value: string = 1;\n',
    'dist/removed.js': '',
  });
  const result = build(root, 'tsconfig.json');
  assert.notEqual(result.status, 0);
  assert.match(result.stdout, /TS2322/);
  assert.ok((await distFiles(root)).includes('removed.js'));
});
