import { render, waitFor } from '@testing-library/react-native';
import { createApiRuntime, REQUEST_ID_HEADER } from '@baukit/api-runtime';
import { installNativeErrorHandlers, type GlobalErrorHandler } from '@baukit/telemetry-native';

import { ThemedErrorBoundary } from './app-status';
import { initializeI18n } from './localization/i18n';
import { createAppTelemetry, TELEMETRY_PATH } from './telemetry';

jest.mock('./theme', () => {
  const theme = jest.requireActual<typeof import('./theme')>('./theme');
  return { ...theme, useTheme: () => ({ theme: theme.createTheme('light') }) };
});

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

let counter = 0;
function randomBytes(length: number): Uint8Array {
  counter += 1;
  return new Uint8Array(length).fill(counter);
}

function traceIdOf(report: Report | undefined): string | undefined {
  return /"traceId":"([0-9a-f]{32})"/.exec(report?.body ?? '')?.[1];
}

function Broken(): never {
  throw new TypeError('render failed for someone@example.com');
}

beforeEach(async () => {
  await initializeI18n('en');
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe('client telemetry', () => {
  it('sends a thrown render error to the API relay with a trace id', async () => {
    jest.spyOn(console, 'error').mockImplementation(() => undefined);
    const { reports, fetch } = recorder();

    await render(
      <ThemedErrorBoundary telemetry={createAppTelemetry(`${API}/`, { fetch, randomBytes })}>
        <Broken />
      </ThemedErrorBoundary>,
    );
    await waitFor(() => {
      expect(reports).toHaveLength(1);
    });

    expect(reports[0]?.url).toBe(`${API}${TELEMETRY_PATH}`);
    expect(traceIdOf(reports[0])).toBeDefined();
    expect(reports[0]?.body).toContain('"TypeError"');
    expect(reports[0]?.body).not.toContain('someone@example.com');
  });

  it('reports an error from the global handler and keeps the previous handler', async () => {
    const { reports, fetch } = recorder();
    const previousCalls: unknown[] = [];
    const previous: GlobalErrorHandler = (error) => {
      previousCalls.push(error);
    };
    let handler: GlobalErrorHandler = previous;
    const errorUtils = {
      getGlobalHandler: () => handler,
      setGlobalHandler: (next: GlobalErrorHandler) => {
        handler = next;
      },
    };
    installNativeErrorHandlers(createAppTelemetry(API, { fetch, randomBytes }), errorUtils);

    handler(new RangeError('native'), true);
    await waitFor(() => {
      expect(reports).toHaveLength(1);
    });

    expect(reports[0]?.body).toContain('"RangeError"');
    expect(previousCalls).toHaveLength(1);
  });

  it('reports a failed API call under the trace id the call sent', async () => {
    const { reports, fetch } = recorder();
    const telemetry = createAppTelemetry(API, { fetch, randomBytes });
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
        return Promise.resolve(new Response('{}', { status: 500, headers }));
      },
    });

    await telemetry.captureError(await api.fetch('/items').catch((error: unknown) => error));

    const traceparent = sent[0]?.headers.get('traceparent') ?? '';
    expect(traceIdOf(reports[0])).toBe(traceparent.split('-')[1]);
  });
});
