import { mobileApp } from '@baukit/eslint-config';

import sensitiveData, { readPersonalFields } from './scripts/eslint-sensitive-data.mjs';

const personalFields = readPersonalFields(`${import.meta.dirname}/../data-inventory.toml`);

export default [
  ...mobileApp({
    root: import.meta.dirname,
    tokenFiles: ['src/tokens.ts', 'src/theme.ts', 'src/settings/accent-presets.ts'],
  }),
  {
    files: ['**/*.{ts,tsx}'],
    plugins: { 'sensitive-data': sensitiveData },
    rules: {
      'sensitive-data/no-sensitive-log': ['error', { personalFields }],
      'sensitive-data/no-async-storage-secret': 'error',
    },
  },
];
