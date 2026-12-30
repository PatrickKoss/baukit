import { existsSync, readdirSync } from 'node:fs';
import { library } from '@baukit/eslint-config';
import { reactWeb } from '@baukit/eslint-config/react-web';
import { defineConfig } from 'eslint/config';
import { devicePackages } from './device-packages.js';

const domFiles = ['packages/navigation/src/web.tsx'];
const toolsTsconfig = './tsconfig.tools.json';
const packagesDir = new URL('packages/', import.meta.url);
const packages = readdirSync(packagesDir);

const ownTsconfigs = packages.map((name) => {
  const testConfig = `./packages/${name}/tsconfig.test.json`;
  const project = existsSync(new URL(`${name}/tsconfig.test.json`, packagesDir))
    ? [testConfig]
    : [`./packages/${name}/tsconfig.json`];
  return {
    files: [`packages/${name}/**`],
    languageOptions: {
      parserOptions: { project },
    },
  };
});

const extraTsconfigs = [
  {
    files: ['packages/*/vitest*.config.ts'],
    languageOptions: {
      parserOptions: { project: [toolsTsconfig] },
    },
  },
  {
    files: ['packages/data-contracts-dexie/src/**/*.browser.test.ts'],
    languageOptions: {
      parserOptions: { project: ['./packages/data-contracts-dexie/tsconfig.browser.json'] },
    },
  },
  {
    files: ['packages/sync-client/src/**/*.browser.test.ts'],
    languageOptions: {
      parserOptions: { project: ['./packages/sync-client/tsconfig.browser.json'] },
    },
  },
  {
    files: ['packages/sync-client/type-tests/**'],
    languageOptions: {
      parserOptions: { project: ['./packages/sync-client/tsconfig.exports.json'] },
    },
  },
];

const signInBundle = {
  files: ['packages/auth-web/src/**/*.ts'],
  ignores: ['**/*.test.ts', '**/test-support/**'],
  rules: {
    '@typescript-eslint/no-restricted-imports': [
      'error',
      {
        paths: [
          {
            name: '@baukit/api-runtime',
            allowTypeImports: true,
            message:
              'The main entry loads openapi-fetch into every sign-in page. Import the value from a subpath, such as @baukit/api-runtime/errors.',
          },
        ],
      },
    ],
  },
};

export default defineConfig(
  ...reactWeb({
    files: [...domFiles, 'packages/async/src/react.ts', 'packages/flags-core/src/react.ts'],
    domFiles,
  }),
  ...library({
    root: import.meta.dirname,
    tsconfigs: [toolsTsconfig],
    deviceFiles: devicePackages(packagesDir).map((name) => `packages/${name}/src/**/*.{ts,tsx}`),
  }),
  ...ownTsconfigs,
  ...extraTsconfigs,
  signInBundle,
);
