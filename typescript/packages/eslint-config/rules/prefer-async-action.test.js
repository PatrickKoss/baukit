import rule from './prefer-async-action.js';
import { testRule } from './rule-tester.js';

testRule('prefer-async-action', rule, {
  valid: [
    'const { run, state } = useAsyncAction(save);',
    'async function run() { try { await save(); } finally { release(); } }',
    'async function run() { try { await save(); } finally { setOpen(false); } }',
    'async function run(id) { setBusy(id); try { await save(); } finally { setBusy(undefined); } }',
    'async function decide() { setBusy(true); try { return await save(); } finally { setBusy(false); } }',
    'async function decide() { setBusy(true); try { await save(); return true; } catch { return false; } finally { setBusy(false); } }',
  ],
  invalid: [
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
