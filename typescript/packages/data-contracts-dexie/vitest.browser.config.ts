import { playwright } from '@vitest/browser-playwright';
import { defineConfig } from 'vitest/config';

import { gateReports } from '../../vitest.gate-reports.js';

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
  test: {
    include: ['src/**/*.browser.test.ts'],
    browser: {
      enabled: true,
      headless: true,
      provider: playwright(),
      instances: [
        {
          browser: 'chromium',
          provider: playwright({ launchOptions: { args: CHROMIUM_LAUNCH_ARGS } }),
        },
        { browser: 'webkit' },
      ],
    },
    ...gateReports('browser'),
  },
});
