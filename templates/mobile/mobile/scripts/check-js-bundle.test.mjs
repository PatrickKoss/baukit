import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

import { brokenAsyncArrows } from './check-js-bundle.mjs';

const CHECK = fileURLToPath(new URL('check-js-bundle.mjs', import.meta.url));

for (const [title, code] of [
  ['a default parameter', 'const list = async (all = false) => (await read()).filter(all);'],
  ['a destructured parameter', 'const list = async ({ all }) => (await read()).filter(all);'],
  ['a rest parameter', 'const list = async (...keys) => (await read()).filter(keys);'],
  ['no await', 'const list = async (all = false) => all;'],
  ['a place inside another function', 'const outer = () => { return async ([key]) => key; };'],
]) {
  test(`finds an async arrow function with ${title}`, () => {
    assert.equal(brokenAsyncArrows(code).length, 1);
  });
}

test('accepts what Hermes compiles correctly', () => {
  const code = `
    const simple = async (all) => (await read()).filter(all);
    const notAsync = (all = false, { key }, ...rest) => [all, key, rest];
    const api = { async list(all = false) { return (await read()).filter(all); } };
    async function list({ all }) { return all; }
  `;
  assert.deepEqual(brokenAsyncArrows(code), []);
});

function check(contents) {
  const directory = mkdtempSync(join(tmpdir(), 'js-bundle-test-'));
  const bundle = join(directory, 'index.android.bundle');
  try {
    writeFileSync(bundle, contents);
    const { status, stderr } = spawnSync(process.execPath, [CHECK, bundle], { encoding: 'utf8' });
    return { status, stderr };
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
}

test('the command fails and names the place of a broken function', () => {
  assert.deepEqual(check('const list = async (all) => all;'), { status: 0, stderr: '' });

  const { status, stderr } = check('var a;\nvar b = async (all = !1) => all;');
  assert.equal(status, 1);
  assert.match(stderr, /index\.android\.bundle:2:9: async \(all = !1\) => all/);
  assert.match(stderr, /--minify false/);
});

test('the command fails on a bundle it cannot read as JavaScript', () => {
  const bytecode = check(Buffer.from('c61fbc03c103191f00', 'hex'));
  assert.equal(bytecode.status, 1);
  assert.match(bytecode.stderr, /is Hermes bytecode/);

  const cutOff = check('const list = async (all = false) => {');
  assert.equal(cutOff.status, 1);
  assert.match(cutOff.stderr, /SyntaxError/);
});
