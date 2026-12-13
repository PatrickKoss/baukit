import assert from 'node:assert/strict';
import { test } from 'node:test';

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

test('a step opens a link in the running app', () => {
  const flow = backFlow([{ ...ROW, steps: [{ open: '/items/7', screen: '/items/7' }] }]);
  assert.match(flow, /SCREEN: \/\n[\s\S]*SCREEN: \/items\/7\n/);
});

test('a table without rows and a step without an action are errors', () => {
  assert.throws(() => backFlow([]), /no rows/);
  assert.throws(() => backFlow([{ ...ROW, steps: [{ screen: '/items' }] }]), /"press" or "open"/);
});
