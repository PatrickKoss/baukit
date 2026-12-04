// @vitest-environment jsdom

import { createApiRuntime, REQUEST_ID_HEADER } from '@baukit/api-runtime';
import { AppErrorBoundary } from '@baukit/telemetry-web';
import { cleanup, render } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';

import { crashCopy } from './api-status';
import { createAppTelemetry, TELEMETRY_PATH } from './telemetry';

const API = 'https://api.example.test';

interface Report {
  readonly url: string;
  readonly body: string;
}

function recorder() {
  const reports: Report[] = [];
  const fetch = (url: string, init: RequestInit): Promise<Response> => {
    reports.push({ url, body: typeof init.body === 'string' ? init.body : '' });
    return Promise.resolve(new Response('{}'));
  };
  return { reports, fetch };
}

function traceIdOf(report: Report | undefined): string | undefined {
  return /"traceId":"([0-9a-f]{32})"/.exec(report?.body ?? '')?.[1];
}

function Broken(): never {
  throw new TypeError('render failed for someone@example.com');
}

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe('client telemetry', () => {
  it('sends a thrown render error to the API relay with a trace id', async () => {
    vi.spyOn(console, 'error').mockImplementation(() => undefined);
    const { reports, fetch } = recorder();

    render(
      <AppErrorBoundary telemetry={createAppTelemetry(`${API}/`, fetch)} copy={crashCopy()}>
        <Broken />
      </AppErrorBoundary>,
    );
    await vi.waitFor(() => {
      expect(reports).toHaveLength(1);
    });

    expect(reports[0]?.url).toBe(`${API}${TELEMETRY_PATH}`);
    expect(traceIdOf(reports[0])).toBeDefined();
    expect(reports[0]?.body).toContain('"TypeError"');
    expect(reports[0]?.body).not.toContain('someone@example.com');
  });

  it('reports a failed API call under the trace id the call sent', async () => {
    const { reports, fetch } = recorder();
    const telemetry = createAppTelemetry(API, fetch);
    const sent: Request[] = [];
    const api = createApiRuntime({
      baseUrl: API,
      environment: 'test',
      retry: false,
      traceparentProvider: telemetry.traceparentProvider,
      fetch: (input, init) => {
        const request = new Request(input, init);
        sent.push(request);
        const headers = { [REQUEST_ID_HEADER]: request.headers.get(REQUEST_ID_HEADER) ?? '' };
        return Promise.resolve(Response.json({}, { status: 500, headers }));
      },
    });

    await telemetry.captureError(await api.fetch('/items').catch((error: unknown) => error));

    const traceparent = sent[0]?.headers.get('traceparent') ?? '';
    expect(traceIdOf(reports[0])).toBe(traceparent.split('-')[1]);
  });
});
