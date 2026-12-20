import { defineConfig, devices } from '@playwright/test';
import { fileURLToPath } from 'node:url';

const webRoot = fileURLToPath(new URL('..', import.meta.url));
// The realm ships with this port. Global setup registers any other port with
// the web client before the specs run.
const port = Number(process.env['E2E_WEB_PORT'] ?? '{{ context.web_port }}');
const defaultStorageStateFile =
  process.env['E2E_WEB_PORT'] === undefined
    ? 'stack-auth-state.json'
    : `stack-auth-state-${String(port)}.json`;
const storageStatePath =
  process.env['E2E_STACK_STORAGE_STATE'] ??
  fileURLToPath(new URL(`../test-results/${defaultStorageStateFile}`, import.meta.url));
const baseURL = `http://localhost:${String(port)}`;
const unauthenticatedSpecs = ['sign-in.spec.ts', 'session.spec.ts'];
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

/**
 * Runs `e2e/stack` against the composed Keycloak and the running API. Start
 * them as the README's Keycloak stack test section describes.
 */
export default defineConfig({
  testDir: './stack',
  testMatch: '*.spec.ts',
  globalSetup: './stack/global-setup.ts',
  globalTeardown: './stack/global-teardown.ts',
  fullyParallel: true,
  forbidOnly: Boolean(process.env['CI']),
  reporter: [['line']],
  expect: { timeout: 20_000 },
  use: { baseURL, trace: 'retain-on-failure' },
  projects: [
    {
      name: 'desktop-chromium-auth',
      testMatch: unauthenticatedSpecs,
      use: {
        ...devices['Desktop Chrome'],
        launchOptions: { args: CHROMIUM_LAUNCH_ARGS },
        storageState: { cookies: [], origins: [] },
      },
    },
    {
      name: 'desktop-chromium',
      testMatch: '*.spec.ts',
      testIgnore: unauthenticatedSpecs,
      use: {
        ...devices['Desktop Chrome'],
        launchOptions: { args: CHROMIUM_LAUNCH_ARGS },
        storageState: storageStatePath,
      },
    },
  ],
  webServer: {
    command: `node scripts/serve-dist.mjs --host localhost --port ${String(port)} --dir dist`,
    cwd: webRoot,
    url: baseURL,
    reuseExistingServer: process.env['E2E_REUSE_SERVER'] === '1',
    timeout: 120_000,
  },
});
