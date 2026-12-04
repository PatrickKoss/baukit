import { failOnUnexpectedConsole } from '@baukit/telemetry-web/testing';
import { afterAll, afterEach, vi } from 'vitest';

failOnUnexpectedConsole({ afterEach, afterAll });

// main.tsx loads the config before any app module runs. Tests import app modules directly, so
// every fresh copy of the module starts with the test config, also after vi.resetModules().
vi.mock('./runtime-config', async (importOriginal) => {
  const actual = await importOriginal<typeof import('./runtime-config')>();
  const { TEST_RUNTIME_CONFIG } = await import('./test-runtime-config');
  actual.setRuntimeConfig(TEST_RUNTIME_CONFIG);
  return actual;
});
