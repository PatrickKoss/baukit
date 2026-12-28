import { existsSync } from 'node:fs';
import { join } from 'node:path';
import uiTokens from '@baukit/ui-tokens/eslint';
import { fixupPluginRules, includeIgnoreFile } from '@eslint/compat';
import reactHooks from 'eslint-plugin-react-hooks';
import reactNativeA11y from 'eslint-plugin-react-native-a11y';
import reactRefresh from 'eslint-plugin-react-refresh';
import globals from 'globals';
import { adoptedRules, reactQueryRules } from './adopted-rules.js';
import { domainLayerRules } from './domain-rules.js';
import { baukitPlugin } from './plugin.js';
import { base, scripts, sourceFiles, testFiles, testRelaxedRules } from './presets.js';
import { boxShadowRules, reactAppRules, reactNativeRules } from './react-rules.js';
import { GENERATED_DIRECTORIES } from './repository.js';
import { specFiles, testRules } from './rules-for-tests.js';
import { domAccessibility } from './react-web.js';
import { expoRouterRules, tanstackRoutes } from './router-rules.js';

const jsxFiles = ['**/*.tsx'];
const e2eFiles = ['**/e2e/**'];
const servedFiles = ['public/**'];
/** Node scripts whose Playwright callbacks run in the page. */
const browserScriptFiles = ['**/*.browser.{js,mjs}'];
const serviceWorkerFiles = [
  '**/sw.{js,mjs}',
  '**/*service-worker.{js,mjs}',
  '**/*pwa-worker.{js,mjs}',
];
const jestSetupFiles = ['**/jest.setup.{js,cjs,mjs}'];
const maestroFiles = ['**/.maestro/**/*.js'];

/** What Maestro's JavaScript engine gives a `runScript` file. Flow `env` values are globals too. */
const maestroGlobals = {
  http: 'readonly',
  json: 'readonly',
  maestro: 'readonly',
  output: 'writable',
};

const runtimeGlobals = [
  { files: serviceWorkerFiles, languageOptions: { globals: globals.serviceworker } },
  { files: jestSetupFiles, languageOptions: { globals: globals.jest } },
  { files: maestroFiles, languageOptions: { globals: maestroGlobals } },
];

const WEB_TOKEN_FILES = ['src/tokens.css', 'src/styles.css'];
const MOBILE_TOKEN_FILES = ['src/tokens.ts', 'src/theme.ts', 'src/theme/tokens.ts'];

/** Build output and generated code. The audit fails on a file here without `@generated`, unless Git ignores it. */
const generatedOutput = GENERATED_DIRECTORIES.map((directory) => `**/${directory}/**`);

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

const productionFiles = {
  files: sourceFiles,
  ignores: [...testFiles, ...specFiles, ...e2eFiles],
  plugins: { baukit: baukitPlugin },
};

const ownRules = {
  ...productionFiles,
  rules: {
    'baukit/no-deferred-set-state': 'error',
    'baukit/no-discarded-error': 'error',
    'baukit/no-hook-result-prop': 'error',
    'baukit/no-number-fallback': 'error',
    'baukit/no-setter-bag': 'error',
    'baukit/no-sticky-rejection': 'error',
    'baukit/no-test-branch': 'error',
    'baukit/no-text-instant-order': 'error',
    'baukit/no-updater-side-effect': 'error',
    'baukit/no-utc-day': 'error',
    'baukit/prefer-async-action': 'error',
    'baukit/secure-store-accessible': 'error',
    'baukit/stable-async-load': 'error',
    'baukit/typed-error-code': 'error',
  },
};

/** An app on a device shows the days of its user. A server or a dashboard may mean the UTC day. */
const userDayRules = {
  ...productionFiles,
  rules: { 'baukit/no-utc-day': ['error', { today: true }] },
};

/** Code that Expo bundles for a device. Metro takes a `.web` file for the browser only. */
const deviceRules = (files = ['**/*.{ts,tsx}']) => ({
  ...productionFiles,
  files,
  ignores: [...productionFiles.ignores, '**/*.web.{ts,tsx}'],
  rules: {
    'baukit/no-missing-device-crypto': 'error',
    'baukit/no-missing-hermes-api': 'error',
    'baukit/secure-store-key': 'error',
  },
});

/** `@baukit/type-guards` declares the guards that the rule wants everyone to import. */
const guardRules = {
  ...productionFiles,
  ignores: [...productionFiles.ignores, '**/packages/type-guards/**'],
  rules: { 'baukit/no-local-type-guard': 'error' },
};

function localizedRules(localized) {
  if (!localized) return [];
  const options = typeof localized === 'object' ? localized : {};
  const copyOptions = {
    ...(options.allowedText === undefined ? {} : { allowedText: options.allowedText }),
    ...(options.copyProps === undefined ? {} : { copyProps: options.copyProps }),
    ...(options.ignoredComponents === undefined
      ? {}
      : { ignoredComponents: options.ignoredComponents }),
  };
  const hasCopyOptions = Object.keys(copyOptions).length > 0;
  return [
    {
      ...productionFiles,
      rules: {
        'baukit/no-unlocalized-copy': hasCopyOptions ? ['error', copyOptions] : 'error',
        'baukit/no-implicit-locale-format':
          options.allowedLocales === undefined
            ? 'error'
            : ['error', { allowedLocales: options.allowedLocales }],
      },
    },
  ];
}

/**
 * A tool may print the text of an exception, an app may not show it. A generic library has to assert
 * its type parameters, an app can check its data.
 */
const appRules = ({ root, stableQueryDeps, localized }) => [
  {
    ...productionFiles,
    rules: {
      'baukit/no-error-message-text': 'error',
      '@typescript-eslint/no-unsafe-type-assertion': 'error',
    },
  },
  ...localizedRules(localized),
  ...reactQueryRules(root, stableQueryDeps).map((config) => ({ ...productionFiles, ...config })),
];

/** Rules for every TypeScript and JavaScript file. Playwright's `use` is not a React hook. */
function shared(options) {
  return [
    ...base(),
    { ...reactHooks.configs.flat.recommended, files: sourceFiles, ignores: e2eFiles },
    { files: specFiles, rules: testRelaxedRules },
    { ...productionFiles, ...adoptedRules },
    ownRules,
    guardRules,
    ...testRules,
    typed(options),
    ...scripts(),
    {
      files: options.browserFiles ?? [...servedFiles, ...browserScriptFiles],
      languageOptions: { globals: globals.browser },
    },
    ...runtimeGlobals,
  ];
}

function noRawColor(allowedFiles) {
  return {
    files: sourceFiles,
    ignores: [...testFiles, ...specFiles, ...e2eFiles],
    plugins: { '@baukit/ui-tokens': uiTokens },
    rules: { '@baukit/ui-tokens/no-raw-color': ['error', { allowedFiles }] },
  };
}

const nativeAccessibility = {
  files: jsxFiles,
  plugins: { 'react-native-a11y': fixupPluginRules(reactNativeA11y) },
  rules: reactNativeA11y.configs.all.rules,
};

/** The rules of each kind of package, without the ignores. The audit compares against these. */
export const kinds = {
  webApp: ({ tokenFiles = WEB_TOKEN_FILES, tanstackRouteFiles, ...options }) => [
    ...shared({ ...options, globals: { ...globals.browser, ...globals.node } }),
    ...appRules(options),
    { ...productionFiles, ...reactAppRules },
    { ...productionFiles, rules: { 'baukit/no-reloading-link': 'error' } },
    domAccessibility(jsxFiles),
    { ...reactRefresh.configs.vite, files: ['**/src/**/*.tsx'] },
    ...tanstackRoutes(tanstackRouteFiles),
    noRawColor(tokenFiles),
    domainLayerRules,
  ],
  mobileApp: ({ tokenFiles = MOBILE_TOKEN_FILES, ...options }) => [
    ...shared({ ...options, globals: { ...globals.browser, ...globals.node } }),
    ...appRules(options),
    { ...productionFiles, ...reactAppRules },
    { ...productionFiles, ...reactNativeRules },
    { ...productionFiles, rules: expoRouterRules },
    userDayRules,
    deviceRules(),
    // Token files name their shadow levels `elevation`, like the style property the rule looks for.
    {
      ...productionFiles,
      ...boxShadowRules,
      ignores: [...productionFiles.ignores, ...tokenFiles],
    },
    nativeAccessibility,
    noRawColor(tokenFiles),
    domainLayerRules,
  ],
  extension: (options) => [
    ...shared({
      ...options,
      globals: { ...globals.browser, ...globals.webextensions, ...globals.node },
    }),
    ...appRules(options),
    domAccessibility(jsxFiles),
    { files: servedFiles, languageOptions: { globals: globals.webextensions } },
  ],
  library: ({ deviceFiles, ...options }) => [
    ...shared({ ...options, globals: globals.node }),
    ...(deviceFiles === undefined ? [] : [deviceRules(deviceFiles)]),
  ],
};

/** Config for a React app on Vite. */
export const webApp = (options) => [...ignored(options.root), ...kinds.webApp(options)];

/** Config for an Expo app. */
export const mobileApp = (options) => [...ignored(options.root), ...kinds.mobileApp(options)];

/** Config for a browser extension. */
export const extension = (options) => [...ignored(options.root), ...kinds.extension(options)];

/** Config for packages and tools without an app. */
export const library = (options) => [...ignored(options.root), ...kinds.library(options)];
