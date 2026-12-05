import rule from './no-empty-expect.js';
import { testRule } from './rule-tester.js';

testRule('no-empty-expect', rule, {
  valid: [
    'expect(total).toBe(3);',
    'const pending = expect(load()).rejects.toThrow(); await pending;',
    'await expect(page).toHaveURL("/");',
    'const checked = expect(total);',
  ],
  invalid: [
    ['expect(total);', 'empty'],
    ['await expect(load());', 'empty'],
  ],
});
