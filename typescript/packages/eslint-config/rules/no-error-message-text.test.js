import assert from 'node:assert/strict';
import { test } from 'node:test';
import rule from './no-error-message-text.js';
import { testRule } from './rule-tester.js';

const text = 'error instanceof Error ? error.message : "failed"';

testRule('no-error-message-text', rule, {
  valid: [
    `log(${text});`,
    `const message = ${text};`,
    `throw new ImportError(${text});`,
    `status.setFailure(${text});`,
    'setError(error instanceof Error ? error : undefined);',
    'setError(error instanceof FormError ? error.message : t("failed"));',
  ],
  invalid: [
    [`setError(${text});`, 'text'],
    [`form.setError(${text});`, 'text'],
    [`function textOf(error: unknown) { return ${text}; }`, 'text'],
    [`const textOf = (error: unknown) => ${text};`, 'text'],
    [`const state = { status: "failed", message: ${text} };`, 'text'],
  ],
});

test('no-error-message-text names the handling it accepts', () => {
  assert.match(
    Object.values(rule.meta.messages).join(' '),
    /A worker or another channel sends the code/,
  );
});
