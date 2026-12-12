import { defineConfig } from '@playwright/test';

/** Run this through `scripts/screenshots.sh`. Outside its image the fonts differ. */
export default defineConfig({
  testDir: './screenshots',
  outputDir: '../test-results/screenshots',
  snapshotPathTemplate: '{testDir}/baselines/{arg}{ext}',
  fullyParallel: true,
  forbidOnly: Boolean(process.env['CI']),
  workers: 2,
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
    locale: 'en-US',
    timezoneId: 'UTC',
    contextOptions: { reducedMotion: 'reduce' },
    serviceWorkers: 'block',
  },
});
