import { configDefaults, defineConfig } from 'vitest/config';

import { gateReports } from './vitest.gate-reports.js';

export default defineConfig({
  test: {
    include: ['src/**/*.test.{ts,tsx}'],
    exclude: [...configDefaults.exclude, 'src/**/*.browser.test.{ts,tsx}'],
    ...gateReports('unit'),
  },
});
