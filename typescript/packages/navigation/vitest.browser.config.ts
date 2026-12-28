import { playwright } from '@vitest/browser-playwright';
import { defineConfig, type Plugin } from 'vitest/config';

import { gateReports } from '../../vitest.gate-reports.js';

const WEB_FIRST = [
  '.web.mjs',
  '.web.js',
  '.web.ts',
  '.web.tsx',
  '.mjs',
  '.js',
  '.ts',
  '.tsx',
  '.json',
];
const EXPO_GLOBALS = `globalThis.process = { env: { NODE_ENV: 'development', EXPO_OS: 'web', EXPO_BASE_URL: '' } };
globalThis.__DEV__ = true;
globalThis.global = globalThis;`;

/**
 * Notes the time of every history update of the app on the top page, which every test file shares.
 * `expectScreen` reads it to stay under WebKit's limit of 100 updates in 10 seconds for a page.
 * `expectStarted` reads whether this page load has written yet.
 */
const HISTORY_LEDGER = `const ledger = (top.historyUpdates ??= []);
for (const method of ['pushState', 'replaceState']) {
  const update = History.prototype[method];
  History.prototype[method] = function (...args) {
    ledger.push(Date.now());
    window.hasWrittenHistory = true;
    return update.apply(this, args);
  };
}`;

/** The test app for each first part of the path. Every other path opens the Expo Router app. */
const APPS: Record<string, string> = {
  'react-router': 'react-router-app.tsx',
  scroll: 'scroll-app.ts',
  wizard: 'wizard-app.tsx',
};

/** Vitest runs a test file in a frame whose address names the frame. */
const VITEST_PAGE = /__vitest|[?&]iframeId=/;

const appPage = (url: string) =>
  `<!doctype html><script>${EXPO_GLOBALS}\n${HISTORY_LEDGER}</script><body><script type="module" src="/src/test-support/${APPS[url.split('/')[1] ?? ''] ?? 'expo-app.tsx'}"></script>`;

/**
 * Answers a page load in a test frame with the app for that address, as a web server does. It comes
 * before the handlers of Vitest, which answers `/` itself.
 */
const appPages: Plugin = {
  name: 'app-pages',
  configureServer(server) {
    const { middlewares } = server;
    middlewares.use((request, response, next) => {
      const url = request.url ?? '';
      if (request.headers['sec-fetch-dest'] !== 'iframe' || VITEST_PAGE.test(url)) {
        next();
        return;
      }
      response.setHeader('Content-Type', 'text/html');
      response.end(appPage(url));
    });
    middlewares.stack.unshift(...middlewares.stack.splice(-1));
  },
};

const CHROMIUM_LAUNCH_ARGS = [
  '--disable-dev-shm-usage',
  '--disable-gpu',
  '--disable-background-networking',
  '--disable-background-timer-throttling',
  '--disable-renderer-backgrounding',
  '--disable-component-update',
  '--disable-extensions',
  '--disable-sync',
  '--metrics-recording-only',
  '--no-first-run',
  '--js-flags=--max-old-space-size=512',
];

export default defineConfig({
  plugins: [appPages],
  resolve: {
    alias: [{ find: /^react-native$/, replacement: 'react-native-web' }],
    extensions: WEB_FIRST,
  },
  optimizeDeps: {
    include: [
      'expo-router',
      'expo-router/build/global-state/stateUtils.js',
      'expo-router/build/global-state/store.js',
      'expo-router/build/global-state/storeContext.js',
      'react-dom/client',
      'react-router',
      'react-router/dom',
    ],
    rolldownOptions: {
      shimMissingExports: true,
      resolve: { extensions: WEB_FIRST },
      moduleTypes: { '.js': 'jsx' },
    },
  },
  test: {
    include: ['src/**/*.browser.test.tsx'],
    browser: {
      enabled: true,
      headless: true,
      provider: playwright(),
      instances: [
        {
          browser: 'chromium',
          provider: playwright({ launchOptions: { args: CHROMIUM_LAUNCH_ARGS } }),
          sequence: { groupOrder: 0 },
        },
        {
          browser: 'webkit',
          sequence: { groupOrder: 1 },
        },
      ],
    },
    ...gateReports('browser'),
  },
});
