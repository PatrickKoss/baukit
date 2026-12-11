import { playwright } from '@vitest/browser-playwright';
import { defineConfig } from 'vitest/config';

import { gateReports } from '../../vitest.gate-reports.js';

export default defineConfig({
  test: {
    include: ['src/**/*.browser.test.ts'],
    browser: {
      enabled: true,
      headless: true,
      provider: playwright(),
      instances: [{ browser: 'chromium' }, { browser: 'webkit' }],
    },
    ...gateReports('browser'),
  },
});
