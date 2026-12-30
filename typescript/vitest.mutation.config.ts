import { mergeConfig } from 'vitest/config';

import base from './vitest.config.js';

const INSTRUMENTED_TEST_LIMIT_MS = 30_000;

export default mergeConfig(base, { test: { testTimeout: INSTRUMENTED_TEST_LIMIT_MS } });
