import { defineConfig } from '@playwright/test';

import stack from './playwright.stack.config';

/**
 * Runs `e2e/faults` against the Compose `trace` profile. The specs pause and
 * restart Compose services, so run them only against a disposable project.
 */
export default defineConfig({
  ...stack,
  testDir: './faults',
  globalSetup: './faults/global-setup.ts',
  fullyParallel: false,
  workers: 1,
});
