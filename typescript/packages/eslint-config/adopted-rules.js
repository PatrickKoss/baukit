import { join } from 'node:path';
import eslintReact from '@eslint-react/eslint-plugin';
import reactQuery from '@tanstack/eslint-plugin-query';
import unicorn from 'eslint-plugin-unicorn';
import { readJson } from './repository.js';

/** Single rules from ESLint and its plugins. A preset would add rules on every plugin bump. */
export const adoptedRules = {
  plugins: { '@eslint-react': eslintReact, unicorn },
  rules: {
    eqeqeq: ['error', 'always', { null: 'ignore' }],
    'no-nested-ternary': 'error',
    'no-param-reassign': 'error',
    'preserve-caught-error': ['error', { requireCatchParameter: true }],
    '@typescript-eslint/consistent-type-exports': 'error',
    '@typescript-eslint/consistent-type-imports': ['error', { disallowTypeAnnotations: false }],
    '@typescript-eslint/no-import-type-side-effects': 'error',
    '@typescript-eslint/prefer-readonly': 'error',
    '@typescript-eslint/require-array-sort-compare': 'error',
    '@typescript-eslint/switch-exhaustiveness-check': [
      'error',
      { considerDefaultExhaustiveForUnions: false },
    ],
    '@eslint-react/no-missing-key': 'error',
    '@eslint-react/no-unstable-context-value': 'error',
    '@eslint-react/no-unstable-default-props': 'error',
    'unicorn/no-await-in-promise-methods': 'error',
    'unicorn/no-thenable': 'error',
  },
};

const queryRules = (stableQueryDeps) => ({
  plugins: { '@tanstack/query': reactQuery },
  rules: {
    '@tanstack/query/exhaustive-deps':
      stableQueryDeps === undefined ? 'error' : ['error', { allowlist: stableQueryDeps }],
    '@tanstack/query/infinite-query-property-order': 'error',
    '@tanstack/query/mutation-property-order': 'error',
    '@tanstack/query/no-rest-destructuring': 'error',
    '@tanstack/query/no-unstable-deps': 'error',
    '@tanstack/query/no-void-query-fn': 'error',
    '@tanstack/query/prefer-query-options': 'error',
    '@tanstack/query/stable-query-client': 'error',
  },
});

/**
 * The React Query rules when the package in `root` depends on React Query. `stableQueryDeps` is the
 * upstream `allowlist` of `exhaustive-deps`: variables and types that never change a query's result.
 */
export function reactQueryRules(root, stableQueryDeps) {
  const { dependencies = {} } = readJson(join(root, 'package.json')) ?? {};
  return '@tanstack/react-query' in dependencies ? [queryRules(stableQueryDeps)] : [];
}
