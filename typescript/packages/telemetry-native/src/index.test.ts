import { describe, expect, it, vi } from 'vitest';

vi.mock('react-native', () => ({ StyleSheet: { create: (styles: unknown) => styles } }));

import {
  buildDebugAttributes,
  createTelemetryClient,
  installNativeErrorHandlers,
  type GlobalErrorHandler,
} from './index.js';

class FakeErrorUtils {
  handler: GlobalErrorHandler;

  constructor(handler: GlobalErrorHandler) {
    this.handler = handler;
  }

  getGlobalHandler(): GlobalErrorHandler {
    return this.handler;
  }

  setGlobalHandler(handler: GlobalErrorHandler): void {
    this.handler = handler;
  }
}

describe('installNativeErrorHandlers', () => {
  it('reports the error and still calls the previous handler', () => {
    const previous = vi.fn<GlobalErrorHandler>();
    const errorUtils = new FakeErrorUtils(previous);
    const captureError = vi.fn(() => Promise.resolve());
    installNativeErrorHandlers({ captureError }, errorUtils);
    const error = new TypeError('native');

    errorUtils.handler(error, true);

    expect(captureError).toHaveBeenCalledWith(error, { componentName: 'fatal' });
    expect(previous).toHaveBeenCalledWith(error, true);
  });

  it('restores the previous handler on uninstall', () => {
    const previous = vi.fn<GlobalErrorHandler>();
    const errorUtils = new FakeErrorUtils(previous);
    const uninstall = installNativeErrorHandlers({ captureError: vi.fn() }, errorUtils);

    uninstall();

    expect(errorUtils.handler).toBe(previous);
  });

  it('does nothing without ErrorUtils', () => {
    const captureError = vi.fn();
    const uninstall = installNativeErrorHandlers({ captureError }, undefined);

    expect(uninstall).toBeTypeOf('function');
    expect(captureError).not.toHaveBeenCalled();
  });

  it('re-exports the shared client and debug builder', async () => {
    const bodies: string[] = [];
    const telemetry = createTelemetryClient({
      endpoint: 'https://api.example.test/telemetry/v1/logs',
      appVersion: '1',
      fetch: (_url, init) => {
        bodies.push(typeof init.body === 'string' ? init.body : '');
        return Promise.resolve(new Response('{}'));
      },
    });

    await telemetry.captureError(new Error('hidden'));

    expect(bodies[0]).toContain('"exception.type"');
    expect(bodies[0]).not.toContain('hidden');
    expect(buildDebugAttributes(new Error('shown'), [])[0]?.value.stringValue).toBe('shown');
  });
});
