import { defineConfig, devices } from '@playwright/test';
import { fileURLToPath } from 'node:url';

const port = Number(process.env['E2E_WEB_PORT'] ?? '{{ context.web_preview_port }}');
const baseURL = `http://localhost:${String(port)}`;
const webRoot = fileURLToPath(new URL('..', import.meta.url));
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
const allPurposes = process.env['E2E_ALL_PURPOSES'] === '1';
const logicOnElsewhere = allPurposes ? [] : [/@logic\b/];
const pathPatterns = (value: string | undefined): RegExp[] =>
  (value ?? '')
    .split(',')
    .filter((path) => path !== '')
    .map((path) => fileURLToPath(new URL(`../${path}`, import.meta.url)))
    .map((file) => new RegExp(`^${file.replace(/[.*+?^$()|[\]\\{}]/g, '\\$&')}$`));
const webkitSkip = pathPatterns(process.env['E2E_WEBKIT_SKIP']);
const webkitCritical = pathPatterns(process.env['E2E_WEBKIT_CRITICAL_PATHS']);
const rawWebkitRepeatEach = process.env['E2E_WEBKIT_REPEAT_EACH'];
const webkitRepeatEach =
  rawWebkitRepeatEach !== undefined && /^[1-9][0-9]*$/u.test(rawWebkitRepeatEach)
    ? Number(rawWebkitRepeatEach)
    : 1;
const splitWebkitCritical = webkitCritical.length > 0 && webkitRepeatEach > 1;
const webkitProject = {
  grepInvert: logicOnElsewhere,
  testIgnore: splitWebkitCritical ? [...webkitSkip, ...webkitCritical] : webkitSkip,
};
const webkitCriticalProjects = splitWebkitCritical
  ? [
      {
        name: 'webkit-desktop-critical',
        testMatch: webkitCritical,
        repeatEach: webkitRepeatEach,
        use: { ...devices['Desktop Safari'] },
      },
      {
        name: 'mobile-safari-critical',
        testMatch: webkitCritical,
        repeatEach: webkitRepeatEach,
        use: { ...devices['iPhone 14'] },
      },
    ]
  : [];

/**
 * The gate is hermetic: Playwright builds and serves the app itself and the
 * specs stub every API path from `qa.config.ts`, so no backend, database, or
 * identity provider takes part. Products that need a real stack should add a
 * second project rather than weaken this one.
 */
export default defineConfig({
  testDir: './tests',
  fullyParallel: true,
  forbidOnly: Boolean(process.env['CI']),
  retries: process.env['CI'] === undefined ? 0 : 1,
  workers: process.env['E2E_WORKERS'] === undefined ? 2 : Number(process.env['E2E_WORKERS']),
  reporter: [['line'], ['html', { open: 'never' }]],
  // Query clients retry with backoff before surfacing a failure, so give
  // assertions more room than Playwright's five-second default.
  expect: { timeout: 20_000 },
  use: {
    baseURL,
    // The specs observe application fetches through page.route. A service
    // worker claiming the page would hide them.
    serviceWorkers: 'block',
    trace: 'on-first-retry',
    video: process.env['E2E_VIDEO'] === '1' ? 'on-first-retry' : 'off',
  },
  projects: [
    {
      name: 'desktop-chromium',
      use: {
        ...devices['Desktop Chrome'],
        viewport: { width: 1440, height: 900 },
        launchOptions: { args: CHROMIUM_LAUNCH_ARGS },
      },
    },
    {
      name: 'mobile-chrome',
      grepInvert: logicOnElsewhere,
      use: {
        ...devices['Pixel 7'],
        launchOptions: { args: CHROMIUM_LAUNCH_ARGS },
      },
    },
    { name: 'webkit-desktop', ...webkitProject, use: { ...devices['Desktop Safari'] } },
    { name: 'mobile-safari', ...webkitProject, use: { ...devices['iPhone 14'] } },
    ...webkitCriticalProjects,
  ],
  webServer: {
    command: `node scripts/serve-dist.mjs --host localhost --port ${String(port)} --dir dist`,
    cwd: webRoot,
    url: baseURL,
    reuseExistingServer: process.env['E2E_REUSE_SERVER'] === '1',
    timeout: 120_000,
  },
});
