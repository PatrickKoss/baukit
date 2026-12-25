import { describe, expect, it } from 'vitest';

import { createTelemetryClient, installWebErrorHandlers } from './index.js';
import { RecordingFetch } from './test-support.js';

function setup() {
  const recording = new RecordingFetch();
  const telemetry = createTelemetryClient({
    endpoint: 'https://api.example.test/telemetry/v1/logs',
    appVersion: '1',
    fetch: recording.fetch,
  });
  const target = new EventTarget();
  const uninstall = installWebErrorHandlers(telemetry, target);
  return { recording, target, uninstall };
}

function errorEvent(error: unknown): Event {
  return Object.assign(new Event('error'), { error });
}

function rejectionEvent(reason: unknown): Event {
  return Object.assign(new Event('unhandledrejection'), { reason });
}

async function settle(): Promise<void> {
  await new Promise((resolve) => setTimeout(resolve, 0));
}

describe('installWebErrorHandlers', () => {
  it('reports uncaught errors and unhandled rejections', async () => {
    const { recording, target } = setup();

    target.dispatchEvent(errorEvent(new RangeError('bad')));
    target.dispatchEvent(rejectionEvent(new TypeError('nope')));
    await settle();

    expect(recording.reports.map((report) => report.attributes['exception.type'])).toEqual([
      'RangeError',
      'TypeError',
    ]);
  });

  it.each([
    {
      fails: 'throws',
      captureError: () => {
        throw new Error('no storage');
      },
    },
    { fails: 'rejects', captureError: () => Promise.reject(new Error('no storage')) },
  ])('raises no new error when the client $fails', async ({ captureError }) => {
    const listeners = new Map<string, (event: unknown) => unknown>();
    const target = {
      addEventListener: (type: string, listener: (event: unknown) => unknown) => {
        listeners.set(type, listener);
      },
      removeEventListener: () => undefined,
    };
    installWebErrorHandlers({ captureError }, target);

    for (const listener of listeners.values()) {
      expect(() => listener({ error: new Error('bad'), reason: new Error('bad') })).not.toThrow();
    }
    await settle();

    expect([...listeners.keys()]).toEqual(['error', 'unhandledrejection']);
  });

  it('stops reporting after uninstall', async () => {
    const { recording, target, uninstall } = setup();

    uninstall();
    target.dispatchEvent(errorEvent(new Error('late')));
    await settle();

    expect(recording.reports).toHaveLength(0);
  });
});
