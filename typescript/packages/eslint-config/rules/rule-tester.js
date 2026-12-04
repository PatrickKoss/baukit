import { after, describe, it } from 'node:test';
import { RuleTester } from '@typescript-eslint/rule-tester';

RuleTester.afterAll = after;
RuleTester.describe = describe;
RuleTester.it = it;

/** Runs `valid` and `invalid` cases. Each invalid case is the code and the expected message ids. */
export function testRule(name, rule, { valid, invalid }) {
  const tester = new RuleTester({
    languageOptions: { parserOptions: { ecmaFeatures: { jsx: true } } },
    defaultFilenames: { ts: 'file.tsx', tsx: 'file.tsx' },
  });
  tester.run(name, rule, {
    valid,
    invalid: invalid.map(([code, ...messageIds]) => ({
      code,
      errors: messageIds.map((messageId) => ({ messageId })),
    })),
  });
}
