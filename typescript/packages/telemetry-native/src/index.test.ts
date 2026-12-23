import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const { platform } = vi.hoisted(() => ({ platform: { OS: 'android' } }));
vi.mock('react-native', () => ({
  Platform: platform,
  StyleSheet: { create: (styles: unknown) => styles },
}));

import {
  buildDebugAttributes,
  createTelemetryClient,
  installNativeErrorHandlers,
  type GlobalErrorHandler,
  type RejectionTracker,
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

type TrackerOptions = Parameters<RejectionTracker['enablePromiseRejectionTracker']>[0];

class FakeHermes implements RejectionTracker {
  options: TrackerOptions | undefined;

  enablePromiseRejectionTracker(options: TrackerOptions): void {
    this.options = options;
  }
}

function fakeWindow(): EventTarget {
  const target = new EventTarget();
  vi.stubGlobal('window', target);
  vi.stubGlobal('addEventListener', target.addEventListener.bind(target));
  return target;
}

function windowEvent(type: string, fields: object): Event {
  return Object.assign(new Event(type), fields);
}

afterEach(() => {
  platform.OS = 'android';
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

describe('installNativeErrorHandlers', () => {
  it.each([
    { build: 'release', development: false, isFatal: false, componentName: 'global' },
    { build: 'development', development: true, isFatal: true, componentName: 'fatal' },
  ])(
    'reports an error in a $build build and calls the previous handler at once (fatal: $isFatal)',
    ({ development, isFatal, componentName }) => {
      vi.stubGlobal('__DEV__', development);
      const previous = vi.fn<GlobalErrorHandler>();
      const errorUtils = new FakeErrorUtils(previous);
      const captureError = vi.fn(() => new Promise<void>(() => undefined));
      installNativeErrorHandlers({ captureError }, errorUtils);
      const error = new TypeError('native');

      errorUtils.handler(error, isFatal);

      expect(captureError.mock.calls).toEqual([[error, { componentName }]]);
      expect(previous.mock.calls).toEqual([[error, isFatal]]);
    },
  );

  it('calls the previous handler of a non-fatal error when the client throws', () => {
    const previous = vi.fn<GlobalErrorHandler>();
    const errorUtils = new FakeErrorUtils(previous);
    const captureError = () => {
      throw new Error('no storage');
    };
    installNativeErrorHandlers({ captureError }, errorUtils);
    const error = new TypeError('native');

    errorUtils.handler(error, false);

    expect(previous.mock.calls).toEqual([[error, false]]);
  });

  describe('with a fatal error in a release build', () => {
    beforeEach(() => {
      vi.stubGlobal('__DEV__', false);
      vi.useFakeTimers();
    });

    function crash(report: () => Promise<void>) {
      const previous = vi.fn<GlobalErrorHandler>();
      const errorUtils = new FakeErrorUtils(previous);
      const captureError = vi.fn(report);
      installNativeErrorHandlers({ captureError }, errorUtils);
      const error = new TypeError('native');
      errorUtils.handler(error, true);
      return { previous, errorUtils, captureError, error };
    }

    it('lets the app end only after the report was sent', async () => {
      const { previous, captureError, error } = crash(
        () =>
          new Promise((resolve) => {
            setTimeout(resolve, 1_500);
          }),
      );
      await vi.advanceTimersByTimeAsync(1_000);

      expect(captureError.mock.calls).toEqual([[error, { componentName: 'fatal' }]]);
      expect(previous).not.toHaveBeenCalled();

      await vi.runAllTimersAsync();

      expect(previous.mock.calls).toEqual([[error, true]]);
    });

    it('lets the app end after two seconds without an answer', async () => {
      const { previous, error } = crash(() => new Promise(() => undefined));
      await vi.advanceTimersByTimeAsync(1_999);
      expect(previous).not.toHaveBeenCalled();

      await vi.advanceTimersByTimeAsync(1);

      expect(previous.mock.calls).toEqual([[error, true]]);
    });

    it('lets the app end when the report fails', async () => {
      const { previous, error } = crash(() => Promise.reject(new Error('offline')));

      await vi.advanceTimersByTimeAsync(0);

      expect(previous.mock.calls).toEqual([[error, true]]);
    });

    it('lets the app end when the client throws', async () => {
      const { previous, error } = crash(() => {
        throw new Error('no storage');
      });

      await vi.advanceTimersByTimeAsync(0);

      expect(previous.mock.calls).toEqual([[error, true]]);
    });

    it('reports only the first fatal error while the app waits to end', async () => {
      const { previous, errorUtils, captureError, error } = crash(
        () => new Promise(() => undefined),
      );

      errorUtils.handler(new Error('follows from the first'), true);
      await vi.runAllTimersAsync();

      expect(captureError).toHaveBeenCalledTimes(1);
      expect(previous.mock.calls).toEqual([[error, true]]);
    });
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

  it('reports a promise nobody caught in a release build until it is uninstalled', () => {
    vi.stubGlobal('__DEV__', false);
    const hermes = new FakeHermes();
    const captureError = vi.fn(() => Promise.resolve());
    const uninstall = installNativeErrorHandlers({ captureError }, undefined, hermes);
    const error = new RangeError('rejected');

    hermes.options?.onUnhandled(1, error);
    hermes.options?.onHandled(1);
    uninstall();
    hermes.options?.onUnhandled(2, new Error('late'));

    expect(hermes.options?.allRejections).toBe(true);
    expect(captureError.mock.calls).toEqual([[error, { componentName: 'promise' }]]);
  });

  it("keeps React Native's own promise warning in a development build", () => {
    vi.stubGlobal('__DEV__', true);
    const hermes = new FakeHermes();

    installNativeErrorHandlers({ captureError: vi.fn() }, undefined, hermes);

    expect(hermes.options).toBeUndefined();
  });

  it('reports an error once in a web build whose ErrorUtils throws it again', () => {
    platform.OS = 'web';
    const target = fakeWindow();
    const error = new TypeError('module failed');
    const errorUtils = new FakeErrorUtils(() => {
      target.dispatchEvent(windowEvent('error', { error }));
    });
    const captureError = vi.fn(() => Promise.resolve());
    installNativeErrorHandlers({ captureError }, errorUtils);

    errorUtils.handler(error, true);

    expect(captureError.mock.calls).toEqual([[error]]);
  });

  it('reports a rejected promise in a web build until it is uninstalled', () => {
    platform.OS = 'web';
    const target = fakeWindow();
    const captureError = vi.fn(() => Promise.resolve());
    const uninstall = installNativeErrorHandlers({ captureError });
    const reason = new Error('rejected');

    target.dispatchEvent(windowEvent('unhandledrejection', { reason }));
    uninstall();
    target.dispatchEvent(windowEvent('unhandledrejection', { reason }));

    expect(captureError.mock.calls).toEqual([[reason]]);
  });

  it('installs nothing while a web build renders on the server', () => {
    platform.OS = 'web';
    vi.stubGlobal('addEventListener', undefined);

    expect(installNativeErrorHandlers({ captureError: vi.fn() })).toBeTypeOf('function');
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
