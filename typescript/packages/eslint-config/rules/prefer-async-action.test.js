import assert from 'node:assert/strict';
import { test } from 'node:test';
import rule from './prefer-async-action.js';
import { testRule } from './rule-tester.js';

testRule('prefer-async-action', rule, {
  valid: [
    'const { run, state } = useAsyncAction(save);',
    'async function run() { try { await save(); } finally { release(); } }',
    'async function run() { try { await save(); } finally { setOpen(false); } }',
    'async function run(id) { setBusy(id); try { await save(); } finally { setBusy(undefined); } }',
  ],
  invalid: [
    [
      'async function decide() { setBusy(true); try { return await save(); } finally { setBusy(false); } }',
      'busyFlag',
    ],
    [
      'async function decide() { if (!ready) return false; setBusy(true); try { await save(); return true; } finally { setBusy(false); } }',
      'busyFlag',
    ],
    [
      'async function run() { setBusy(true); try { await save(); } finally { setBusy(false); } }',
      'busyFlag',
    ],
    [
      'async function run() { setBusy(true); try { await save(); items.map((item) => { return item; }); } finally { setBusy(false); } }',
      'busyFlag',
    ],
    [
      'const run = async () => { setBusy(true); try { await save(); } finally { if (active) setBusy(false); } };',
      'busyFlag',
    ],
  ],
});

test('prefer-async-action names runAsync and mutateAsync', () => {
  assert.match(rule.meta.messages.busyFlag, /`runAsync`.*`mutateAsync`/);
});
