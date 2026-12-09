import { defineConfig } from 'vitest/config';

import { gateReports } from './vitest.gate-reports.js';

export default defineConfig({
  test: {
    include: ['src/**/*.test.{ts,tsx}'],
    ...gateReports('unit'),
  },
});
