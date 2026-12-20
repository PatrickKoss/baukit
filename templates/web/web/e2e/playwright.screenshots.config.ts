import { defineConfig } from '@playwright/test';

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
const rawWorkers = Number(process.env['E2E_WORKERS'] ?? '2');
const workers = Number.isFinite(rawWorkers) ? Math.min(2, Math.max(1, Math.trunc(rawWorkers))) : 2;

/** Run this through `scripts/screenshots.sh`. Outside its image the fonts differ. */
export default defineConfig({
  testDir: './screenshots',
  outputDir: '../test-results/screenshots',
  snapshotPathTemplate: '{testDir}/baselines/{arg}{ext}',
  fullyParallel: true,
  forbidOnly: Boolean(process.env['CI']),
  workers,
  reporter: [
    ['line'],
    ['html', { open: 'never', outputFolder: '../playwright-report/screenshots' }],
  ],
  expect: {
    timeout: 20_000,
    toHaveScreenshot: {
      animations: 'disabled',
      caret: 'hide',
      // Every run uses the same browser, so this only absorbs rounding between CPU models.
      threshold: 0.01,
      stylePath: './screenshots/screenshots.css',
    },
  },
  use: {
    browserName: 'chromium',
    launchOptions: { args: CHROMIUM_LAUNCH_ARGS },
    locale: 'en-US',
    timezoneId: 'UTC',
    contextOptions: { reducedMotion: 'reduce' },
    serviceWorkers: 'block',
  },
});
