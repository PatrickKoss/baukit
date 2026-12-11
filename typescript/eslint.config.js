import { library } from '@baukit/eslint-config';
import { reactWeb } from '@baukit/eslint-config/react-web';
import { defineConfig } from 'eslint/config';

const domFiles = ['packages/navigation/src/web.tsx'];

export default defineConfig(
  ...reactWeb({
    files: [...domFiles, 'packages/async/src/react.ts', 'packages/flags-core/src/react.ts'],
    domFiles,
  }),
  ...library({
    root: import.meta.dirname,
    tsconfigs: ['./tsconfig.tools.json', './packages/*/tsconfig*.json'],
  }),
);
