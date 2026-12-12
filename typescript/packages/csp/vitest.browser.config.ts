import { defineConfig } from 'vitest/config';

import { gateReports } from '../../vitest.gate-reports.js';

export default defineConfig({
  test: {
    include: ['src/**/*.browser.test.ts'],
    ...gateReports('browser'),
  },
});
