import { fileURLToPath } from 'node:url';
import { after, describe, it } from 'node:test';
import { RuleTester } from '@typescript-eslint/rule-tester';

RuleTester.afterAll = after;
RuleTester.describe = describe;
RuleTester.it = it;

const FIXTURES = fileURLToPath(new URL('fixtures', import.meta.url));

/** Type information from `fixtures/tsconfig.json`, which compiles each case as a file outside every project. */
const TYPED = {
  projectService: { allowDefaultProject: ['*.tsx'], defaultProject: 'tsconfig.json' },
  tsconfigRootDir: FIXTURES,
};

/**
 * Runs `valid` and `invalid` cases. Each invalid case is the code and the expected message ids.
 * `typed` gives the rule type information, and `options` go to the rule in every case.
 */
export function testRule(name, rule, { valid, invalid }, { typed = false, options = [] } = {}) {
  const tester = new RuleTester({
    languageOptions: { parserOptions: { ecmaFeatures: { jsx: true }, ...(typed ? TYPED : {}) } },
    defaultFilenames: { ts: 'file.tsx', tsx: 'file.tsx' },
  });
  tester.run(name, rule, {
    valid: valid.map((code) => ({ code, options })),
    invalid: invalid.map(([code, ...messageIds]) => ({
      code,
      options,
      errors: messageIds.map((messageId) => ({ messageId })),
    })),
  });
}
