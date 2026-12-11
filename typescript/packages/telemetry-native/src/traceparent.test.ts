import { createApiFetch, REQUEST_ID_HEADER } from '@baukit/api-runtime';
import { describe, expect, it, vi } from 'vitest';

vi.mock('react-native', () => ({ StyleSheet: { create: (styles: unknown) => styles } }));

import { createTelemetryClient } from './index.js';

describe('traceparentProvider on a native api-runtime fetch', () => {
  it('sends a W3C traceparent whose trace id the error report reuses', async () => {
    const reports: string[] = [];
    const telemetry = createTelemetryClient({
      endpoint: 'https://api.example.test/telemetry/v1/logs',
      appVersion: '1.2.3',
      appBuild: '42',
      fetch: (_input, init) => {
        if (typeof init.body === 'string') reports.push(init.body);
        return Promise.resolve(new Response(null, { status: 202 }));
      },
    });
    const sent: Request[] = [];
    const apiFetch = createApiFetch({
      baseUrl: 'https://api.example.test',
      environment: 'test',
      retry: false,
      traceparentProvider: telemetry.traceparentProvider,
      fetch: (input, init) => {
        const request = new Request(input, init);
        sent.push(request);
        return Promise.resolve(
          Response.json(
            { error: 'boom' },
            {
              status: 500,
              headers: { [REQUEST_ID_HEADER]: request.headers.get(REQUEST_ID_HEADER) ?? '' },
            },
          ),
        );
      },
    });

    const failure: unknown = await apiFetch('/items').catch((error: unknown) => error);
    await telemetry.captureError(failure);

    const traceparent = sent[0]?.headers.get('traceparent') ?? '';
    expect(traceparent).toMatch(/^00-[0-9a-f]{32}-[0-9a-f]{16}-01$/);
    expect(reports[0]).toContain(`"traceId":"${traceparent.split('-')[1] ?? 'missing'}"`);
  });
});
