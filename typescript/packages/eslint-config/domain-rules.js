/** Files that hold domain logic: an app's `src/domain/` and workspace packages named `*domain*`. */
export const domainFiles = ['**/src/domain/**', '**/packages/*domain*/**'];

const LAYER_MESSAGE =
  'Domain code stays free of UI, platform, storage and HTTP. Use it in an adapter and pass the domain plain data or a port.';

/** Each group also matches subpaths, such as `react/jsx-runtime` or `expo-router/build`. */
const frameworkGroups = [
  ['react', 'react-*', '@tanstack/react-*', '@react-native/*', '@react-native-*/*'],
  ['expo', 'expo-*', '@expo/*'],
  ['dexie', '@baukit/data-contracts-dexie'],
  [
    '@baukit/api-runtime',
    'axios',
    'ky',
    'got',
    'ofetch',
    'openapi-fetch',
    'node-fetch',
    'cross-fetch',
    'undici',
  ],
];

const browserGlobals = ['fetch', 'window', 'document', 'localStorage', 'sessionStorage'];

/** Domain files may not import React, Expo, Dexie or an HTTP client, type-only imports included. */
export const domainLayerRules = {
  files: domainFiles,
  rules: {
    'no-restricted-imports': [
      'error',
      {
        patterns: frameworkGroups.map((group) => ({
          group,
          message: LAYER_MESSAGE,
          allowTypeImports: false,
        })),
      },
    ],
    'no-restricted-globals': [
      'error',
      ...browserGlobals.map((name) => ({ name, message: LAYER_MESSAGE })),
    ],
  },
};
