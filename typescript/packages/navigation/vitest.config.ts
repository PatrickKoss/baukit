import { defineConfig } from 'vitest/config';

import { gateReports } from '../../vitest.gate-reports.js';

export default defineConfig({
  test: {
    include: [
      'src/**/*.test.ts',
      'src/web.test.tsx',
      'src/expo-page-of-one-record.test.tsx',
      'src/held-params.test.tsx',
    ],
    environment: 'jsdom',
    ...gateReports('unit'),
  },
});
