import { ignoreFailure, reportIgnoredFailures } from '@baukit/async';
import { expect, it, vi } from 'vitest';
import { createTelemetryClient, type TelemetryFetch } from './client.js';

it('sends ignored failures only during a debug session', async () => {
  const fetch = vi.fn<TelemetryFetch>(() => Promise.resolve(new Response()));
  const client = createTelemetryClient({ endpoint: '/telemetry', appVersion: '1.0.0', fetch });
  const stop = reportIgnoredFailures(client);
  await ignoreFailure(Promise.reject(new Error('offline')), 'cache is optional');
  expect(fetch).not.toHaveBeenCalled();

  client.startDebugSession(60_000);
  await ignoreFailure(Promise.reject(new Error('offline')), 'cache is optional');
  expect(fetch).toHaveBeenCalledOnce();
  expect(fetch.mock.calls[0]?.[1].body).toContain('cache is optional');
  stop();
});
