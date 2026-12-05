import playwright from 'eslint-plugin-playwright';
import { baukitPlugin } from './plugin.js';
import { testFiles } from './presets.js';

export const specFiles = ['**/*.spec.{ts,tsx}'];
const e2eSources = ['**/e2e/**/*.{ts,tsx,mts,cts}'];

export const testRules = [
  {
    files: [...testFiles, ...specFiles, ...e2eSources],
    plugins: { baukit: baukitPlugin },
    rules: {
      'baukit/no-catch-only-expect': 'error',
      'baukit/no-empty-expect': 'error',
      'baukit/no-partial-fake': 'error',
      'baukit/no-react-mock': 'error',
      'baukit/no-unchecked-fixture': 'error',
    },
  },
  {
    files: [...specFiles, ...e2eSources],
    plugins: { playwright },
    rules: {
      'playwright/missing-playwright-await': 'error',
      'playwright/prefer-web-first-assertions': 'error',
    },
  },
];
