import rule from './no-number-fallback.js';
import { testRule } from './rule-tester.js';

testRule('no-number-fallback', rule, {
  valid: [
    'const days = Number(text) || 0;',
    'const days = Math.max(1, Number(text) || 1);',
    'const days = Number(text) ?? 7;',
    'const name = text || "none";',
  ],
  invalid: [
    ['const days = Number(text) || 7;', 'zero'],
    ['const days = Number.parseInt(text, 10) || DEFAULT_DAYS;', 'zero'],
  ],
});
