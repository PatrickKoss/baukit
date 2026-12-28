import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { cp, mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

import { backFlow } from './back-flow.mjs';

const ROW = {
  name: 'from a detail',
  start: '/',
  steps: [{ press: 'Items (2)', screen: '/items' }],
  back: ['/'],
};

const linesOf = (flow) => flow.split('\n').map((line) => line.trim());

test('each row starts the app again, walks its steps and goes back until the app closes', () => {
  const lines = linesOf(backFlow([ROW]));
  const walk = lines
    .slice(lines.indexOf('- stopApp'))
    .filter((line) => /^- |^id: |Visible/.test(line));
  assert.deepEqual(walk, [
    '- stopApp',
    '- runFlow:',
    '- tapOn: "Items \\\\(2\\\\)"',
    '- extendedWaitUntil:',
    'id: screen</items>',
    '- back',
    '- extendedWaitUntil:',
    'id: screen</>',
    '- back',
    '- extendedWaitUntil:',
    'notVisible:',
    'id: screen<.*>',
  ]);
});

test('the flow clears the app once and does not stop it a second time', () => {
  const [, launch] = backFlow([ROW]).split('\n---\n');
  assert.match(launch, /^- launchApp:\n {4}clearState: true\n {4}stopApp: false\n/);
});

test('the flow carries the tags of both platforms', () => {
  const [header] = backFlow([ROW]).split('\n---\n');
  assert.match(header, /\ntags:\n {2}- android\n {2}- ios$/);
});

test('a row with a button of the app walks its steps a second time and presses it', () => {
  const flow = backFlow([{ ...ROW, button: { press: 'All items', screen: '/' } }]);
  assert.equal(flow.split('- stopApp').length, 3);
  assert.match(
    flow,
    /- tapOn: "All items"\n\s+- extendedWaitUntil:\n\s+visible:\n\s+id: screen<\/>/,
  );
});

test('a step presses each control on the way to its screen', () => {
  const steps = [{ press: ['Profile', 'App settings'], screen: '/settings' }];
  assert.match(
    backFlow([{ ...ROW, steps }]),
    /- tapOn: "Profile"\n\s+- tapOn: "App settings"\n\s+- extendedWaitUntil:\n\s+visible:\n\s+id: screen<\/settings>/,
  );
});

test('a control with a label per language matches each label and no other text', () => {
  const steps = [{ press: ['Menu', ['Items (2)', 'Einträge|alle']], screen: '/items' }];
  const taps = linesOf(backFlow([{ ...ROW, steps }])).filter((line) => line.startsWith('- tapOn'));
  assert.deepEqual(taps.slice(0, 2), [
    '- tapOn: "Menu"',
    '- tapOn: "Items \\\\(2\\\\)|Einträge\\\\|alle"',
  ]);
});

test('a step opens a link in the running app', () => {
  const flow = backFlow([{ ...ROW, steps: [{ open: '/items/7', screen: '/items/7' }] }]);
  assert.match(flow, /SCREEN: \/\n[\s\S]*SCREEN: \/items\/7\n/);
});

test('a table without rows and a step without an action are errors', () => {
  assert.throws(() => backFlow([]), /no rows/);
  assert.throws(() => backFlow([{ ...ROW, steps: [{ screen: '/items' }] }]), /"press" or "open"/);
});

test('the check fails until the flow matches the table', async () => {
  const root = await mkdtemp(join(tmpdir(), 'back-flow-'));
  try {
    const script = join(root, 'scripts/back-flow.mjs');
    await mkdir(join(root, '.maestro'));
    for (const name of ['back-flow.mjs', 'generated-flow.mjs']) {
      await cp(fileURLToPath(new URL(name, import.meta.url)), join(root, 'scripts', name));
    }
    await writeFile(join(root, '.maestro/navigation-back.json'), JSON.stringify([ROW]));
    const run = (...args) => spawnSync(process.execPath, [script, ...args], { encoding: 'utf8' });

    const stale = run('--check');
    assert.equal(stale.status, 1);
    assert.match(stale.stderr, /navigation-back\.yaml does not match/);
    assert.equal(run().status, 0);
    assert.equal(run('--check').status, 0);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
