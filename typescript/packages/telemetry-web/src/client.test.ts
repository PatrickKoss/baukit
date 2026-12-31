import { createApiFetch, REQUEST_ID_HEADER } from '@baukit/api-runtime';
import { describe, expect, it } from 'vitest';

import { buildDebugAttributes, createTelemetryClient } from './core.js';
import { RecordingFetch } from './test-support.js';

const ENDPOINT = 'https://api.example.test/telemetry/v1/logs';
const DEFAULT_KEYS = [
  'exception.type',
  'component.name',
  'http.route',
  'app.version',
  'app.build',
  'request_id',
];

function client(recording: RecordingFetch, now: () => number = () => 1_000) {
  return createTelemetryClient({
    endpoint: ENDPOINT,
    appVersion: '1.2.3',
    appBuild: '42',
    routeTemplate: () => '/items/:id',
    fetch: recording.fetch,
    now,
  });
}

class ApiFailure extends Error {
  constructor(readonly requestId: string) {
    super('Item 7 of someone@example.com failed');
    this.name = 'ApiError';
  }
}

describe('createTelemetryClient', () => {
  it('sends only the allowlisted attributes at the default level', async () => {
    const recording = new RecordingFetch();
    const telemetry = client(recording);
    telemetry.recordNavigation('/items');

    await telemetry.captureError(new ApiFailure('req-1'), { componentName: 'ItemList' });

    const [report] = recording.reports;
    expect(report?.url).toBe(ENDPOINT);
    expect(Object.keys(report?.attributes ?? {}).every((key) => DEFAULT_KEYS.includes(key))).toBe(
      true,
    );
    expect(report?.attributes).toEqual({
      'exception.type': 'ApiError',
      'component.name': 'ItemList',
      'http.route': '/items/:id',
      'app.version': '1.2.3',
      'app.build': '42',
      request_id: 'req-1',
    });
    expect(JSON.stringify(report)).not.toContain('someone@example.com');
  });

  it('sends a report to its own origin without the cookies of the session', async () => {
    const sent: Request[] = [];
    const telemetry = createTelemetryClient({
      endpoint: ENDPOINT,
      appVersion: '1.2.3',
      appBuild: '42',
      fetch: (input, init) => {
        sent.push(new Request(input, init));
        return Promise.resolve(new Response());
      },
    });

    await telemetry.captureError(new ApiFailure('req-1'));

    expect(sent.map(({ credentials }) => credentials)).toEqual(['omit']);
  });

  it('adds the debug row during a support session and drops it when the session expires', async () => {
    const recording = new RecordingFetch();
    let time = 1_000;
    const telemetry = client(recording, () => time);
    telemetry.recordNavigation('/items');
    telemetry.startDebugSession(5_000);

    expect(telemetry.level()).toBe('debug');
    await telemetry.captureError(new Error('boom'));
    time += 5_000;
    expect(telemetry.level()).toBe('error');
    await telemetry.captureError(new Error('boom'));

    expect(recording.reports[0]?.attributes['exception.message']).toBe('boom');
    expect(recording.reports[0]?.attributes['navigation.steps']).toBe('/items');
    expect(recording.reports[1]?.attributes['exception.message']).toBeUndefined();
  });

  it('reports the trace id the failed request carried', async () => {
    const recording = new RecordingFetch();
    const telemetry = client(recording);
    const sent: Request[] = [];
    const apiFetch = createApiFetch({
      baseUrl: 'https://api.example.test',
      environment: 'test',
      retry: false,
      traceparentProvider: telemetry.traceparentProvider,
      fetch: (input, init) => {
        const request = new Request(input, init);
        sent.push(request);
        const echoed = { [REQUEST_ID_HEADER]: request.headers.get(REQUEST_ID_HEADER) ?? '' };
        return Promise.resolve(Response.json({ error: 'boom' }, { status: 500, headers: echoed }));
      },
    });

    const failure: unknown = await apiFetch('/items').catch((error: unknown) => error);
    await telemetry.captureError(failure);

    const traceparent = sent[0]?.headers.get('traceparent') ?? '';
    expect(traceparent).toMatch(/^00-[0-9a-f]{32}-[0-9a-f]{16}-01$/);
    expect(recording.reports[0]?.traceId).toBe(traceparent.split('-')[1]);
    expect(recording.reports[0]?.attributes['request_id']).toBe(
      sent[0]?.headers.get(REQUEST_ID_HEADER),
    );
  });

  it('gives an error without a request its own trace id', async () => {
    const recording = new RecordingFetch();
    await client(recording).captureError('plain string');

    expect(recording.reports[0]?.traceId).toMatch(/^[0-9a-f]{32}$/);
    expect(recording.reports[0]?.attributes['exception.type']).toBe('string');
  });

  it('drops reports over the per-minute budget', async () => {
    const recording = new RecordingFetch();
    const telemetry = createTelemetryClient({
      endpoint: ENDPOINT,
      appVersion: '1',
      fetch: recording.fetch,
      now: () => 0,
      maxReportsPerMinute: 2,
    });

    await Promise.all([1, 2, 3].map(() => telemetry.captureError(new Error('x'))));

    expect(recording.reports).toHaveLength(2);
  });

  it('swallows transport failures', async () => {
    const telemetry = createTelemetryClient({
      endpoint: ENDPOINT,
      appVersion: '1',
      fetch: () => Promise.reject(new TypeError('offline')),
    });

    await expect(telemetry.captureError(new Error('x'))).resolves.toBeUndefined();
  });
});

describe('buildDebugAttributes', () => {
  it('strips query strings and fragments from stack frames', () => {
    const error = new Error('boom');
    error.stack =
      'Error: boom\n    at load (https://app.example.test/assets/app.js?token=abc:10:5)\n    at https://app.example.test/main.js#frag:3:1';

    const stack = buildDebugAttributes(error, []).find(
      (attribute) => attribute.key === 'exception.stacktrace',
    )?.value.stringValue;

    expect(stack).toContain('https://app.example.test/assets/app.js:10:5');
    expect(stack).toContain('https://app.example.test/main.js:3:1');
    expect(stack).not.toContain('token=abc');
  });

  it.each([
    ['    at Client.#refresh (https://app.example.test/app.js', ':10:5)'],
    ['    at async #load (https://app.example.test/', ':10:5)'],
    ['#refresh@https://app.example.test/app.js', ':10:5'],
    ['    at eval (eval at #run (https://app.example.test/app.js', ':1:23), <anonymous>:1:1)'],
    ['Error: no answer from /api/tasks', ' in time'],
  ])('keeps the names of private methods in the frame %s', (before, after) => {
    for (const suffix of ['', '?token=abc', '#frag', '?next=/?a#b&state=x:y(z)w']) {
      const error = new Error('boom');
      error.stack = `Error: boom\n${before}${suffix}${after}`;
      const stack = buildDebugAttributes(error, []).find(
        (attribute) => attribute.key === 'exception.stacktrace',
      )?.value.stringValue;
      expect(stack).toBe(`Error: boom\n${before}${after}`);
    }
  });

  it('keeps the last ten route templates', () => {
    const history = Array.from({ length: 12 }, (_, index) => `/r${String(index)}`);
    const steps = buildDebugAttributes(undefined, history).find(
      (attribute) => attribute.key === 'navigation.steps',
    )?.value.stringValue;

    expect(steps?.split(' > ')).toEqual(history.slice(2));
  });
});
