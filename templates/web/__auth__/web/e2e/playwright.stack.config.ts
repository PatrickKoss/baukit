import { defineConfig, devices } from '@playwright/test';
import { fileURLToPath } from 'node:url';

const webRoot = fileURLToPath(new URL('..', import.meta.url));
const storageStatePath = fileURLToPath(
  new URL('../test-results/stack-auth-state.json', import.meta.url),
);
// The realm ships with this port. Global setup registers any other port with
// the web client before the specs run.
const port = Number(process.env['E2E_WEB_PORT'] ?? '{{ context.web_port }}');
const baseURL = `http://localhost:${String(port)}`;
const unauthenticatedSpecs = ['sign-in.spec.ts', 'session.spec.ts'];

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
        storageState: { cookies: [], origins: [] },
      },
    },
    {
      name: 'desktop-chromium',
      testMatch: '*.spec.ts',
      testIgnore: unauthenticatedSpecs,
      use: {
        ...devices['Desktop Chrome'],
        storageState: storageStatePath,
      },
    },
  ],
  webServer: {
    command: `node scripts/serve-dist.mjs --host localhost --port ${String(port)} --dir dist`,
    cwd: webRoot,
    url: baseURL,
    reuseExistingServer: true,
    timeout: 120_000,
  },
});
