import { library } from '../typescript/node_modules/@baukit/eslint-config/index.js';

export default [
  ...library({ root: import.meta.dirname }),
  { files: ['smoke/**'], languageOptions: { globals: { __ENV: 'readonly' } } },
];
