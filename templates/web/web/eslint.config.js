import { webApp } from '@baukit/eslint-config';

export default webApp({
  root: import.meta.dirname,
  tokenFiles: ['src/tokens.css', 'src/styles.css', 'src/settings/accent-presets.ts'],
});
