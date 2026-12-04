import rule from './no-test-branch.js';
import { testRule } from './rule-tester.js';

testRule('no-test-branch', rule, {
  valid: [
    "if (process.env.NODE_ENV === 'production') report();",
    "if (kind === 'test') run();",
    "if (process.env.NODE_ENV === 'test') throw new Error('Missing text');",
    "if (process.env.NODE_ENV === 'test') { throw new Error('Missing text'); }",
  ],
  invalid: [
    ["if (process.env.NODE_ENV === 'test') return;", 'test'],
    ["if (import.meta.env.MODE !== 'test') { for (const item of items) send(item); }", 'test'],
    ["const useFocus = 'test' === process.env['NODE_ENV'] ? useFake : useReal;", 'test'],
  ],
});
