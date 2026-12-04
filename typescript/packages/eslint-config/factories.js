import { existsSync } from 'node:fs';
import { join } from 'node:path';
import uiTokens from '@baukit/ui-tokens/eslint';
import { fixupPluginRules, includeIgnoreFile } from '@eslint/compat';
import jsxA11y from 'eslint-plugin-jsx-a11y';
import reactHooks from 'eslint-plugin-react-hooks';
import reactNativeA11y from 'eslint-plugin-react-native-a11y';
import reactRefresh from 'eslint-plugin-react-refresh';
import globals from 'globals';
import { base, scripts, sourceFiles, testRelaxedRules } from './presets.js';

const jsxFiles = ['**/*.tsx'];
const e2eFiles = ['**/e2e/**'];
const specFiles = ['**/*.spec.{ts,tsx}'];
const servedFiles = ['public/**'];

const WEB_TOKEN_FILES = ['src/tokens.css', 'src/styles.css'];
const MOBILE_TOKEN_FILES = ['src/tokens.ts', 'src/theme.ts'];

/** Build output and generated code. The audit fails on a tracked file here without `@generated`. */
const generatedOutput = [
  '**/dist/**',
  '**/coverage/**',
  '**/generated/**',
  '**/.expo/**',
  '**/.turbo/**',
];

function ignored(root) {
  const gitignore = join(root, '.gitignore');
  return [
    { ignores: generatedOutput },
    ...(existsSync(gitignore) ? [includeIgnoreFile(gitignore)] : []),
  ];
}

function typed({ root, tsconfigs, globals: sourceGlobals }) {
  const project = tsconfigs === undefined ? { projectService: true } : { project: tsconfigs };
  return {
    files: sourceFiles,
    languageOptions: {
      globals: sourceGlobals,
      parserOptions: { ...project, tsconfigRootDir: root },
    },
  };
}

/** Rules for every TypeScript and JavaScript file. Playwright's `use` is not a React hook. */
function shared(options) {
  return [
    ...base(),
    { ...reactHooks.configs.flat.recommended, files: sourceFiles, ignores: e2eFiles },
    { files: specFiles, rules: testRelaxedRules },
    typed(options),
    ...scripts(),
    {
      files: options.browserFiles ?? servedFiles,
      languageOptions: { globals: globals.browser },
    },
  ];
}

function noRawColor(allowedFiles) {
  return {
    files: sourceFiles,
    ignores: e2eFiles,
    plugins: { '@baukit/ui-tokens': uiTokens },
    rules: { '@baukit/ui-tokens/no-raw-color': ['error', { allowedFiles }] },
  };
}

const domAccessibility = { ...jsxA11y.flatConfigs.recommended, files: jsxFiles };

const nativeAccessibility = {
  files: jsxFiles,
  plugins: { 'react-native-a11y': fixupPluginRules(reactNativeA11y) },
  rules: reactNativeA11y.configs.all.rules,
};

/** The rules of each kind of package, without the ignores. The audit compares against these. */
export const kinds = {
  webApp: ({ tokenFiles = WEB_TOKEN_FILES, ...options }) => [
    ...shared({ ...options, globals: { ...globals.browser, ...globals.node } }),
    domAccessibility,
    { ...reactRefresh.configs.vite, files: ['**/src/**/*.tsx'] },
    noRawColor(tokenFiles),
  ],
  mobileApp: ({ tokenFiles = MOBILE_TOKEN_FILES, ...options }) => [
    ...shared({ ...options, globals: { ...globals.browser, ...globals.node } }),
    nativeAccessibility,
    noRawColor(tokenFiles),
  ],
  extension: (options) => [
    ...shared({
      ...options,
      globals: { ...globals.browser, ...globals.webextensions, ...globals.node },
    }),
    domAccessibility,
    { files: servedFiles, languageOptions: { globals: globals.webextensions } },
  ],
  library: (options) => shared({ ...options, globals: globals.node }),
};

/** Config for a React app on Vite. */
export const webApp = (options) => [...ignored(options.root), ...kinds.webApp(options)];

/** Config for an Expo app. */
export const mobileApp = (options) => [...ignored(options.root), ...kinds.mobileApp(options)];

/** Config for a browser extension. */
export const extension = (options) => [...ignored(options.root), ...kinds.extension(options)];

/** Config for packages and tools without an app. */
export const library = (options) => [...ignored(options.root), ...kinds.library(options)];
