import { playwright } from '@vitest/browser-playwright';
import { defineConfig } from 'vitest/config';

import { inChromiumAndWebkit } from '../../vitest.browsers.js';

export default defineConfig({
  test: { include: ['src/**/*.browser.test.ts'], ...inChromiumAndWebkit(playwright) },
});
