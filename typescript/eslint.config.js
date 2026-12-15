import { readdirSync } from 'node:fs';
import { library } from '@baukit/eslint-config';
import { reactWeb } from '@baukit/eslint-config/react-web';
import { defineConfig } from 'eslint/config';

const domFiles = ['packages/navigation/src/web.tsx'];
const toolsTsconfig = './tsconfig.tools.json';
const packages = readdirSync(new URL('packages', import.meta.url));

const ownTsconfigs = packages.map((name) => ({
  files: [`packages/${name}/**`],
  languageOptions: {
    parserOptions: { project: [toolsTsconfig, `./packages/${name}/tsconfig*.json`] },
  },
}));

export default defineConfig(
  ...reactWeb({
    files: [...domFiles, 'packages/async/src/react.ts', 'packages/flags-core/src/react.ts'],
    domFiles,
  }),
  ...library({
    root: import.meta.dirname,
    tsconfigs: [toolsTsconfig],
  }),
  ...ownTsconfigs,
);
