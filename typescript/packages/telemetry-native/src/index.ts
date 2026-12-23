import { installWebErrorHandlers } from '@baukit/telemetry-web';
import type { TelemetryClient } from '@baukit/telemetry-web/core';
import { Platform } from 'react-native';

export {
  AppErrorBoundary,
  type AppErrorBoundaryProps,
  type FailureColors,
  type FailureCopy,
} from './app-error-boundary.js';
export * from '@baukit/telemetry-web/core';

/** React Native's global error handler signature. */
export type GlobalErrorHandler = (error: unknown, isFatal?: boolean) => void;

/** The part of React Native's `ErrorUtils` global the handler needs. */
export interface ErrorUtilsLike {
  getGlobalHandler(): GlobalErrorHandler;
  setGlobalHandler(handler: GlobalErrorHandler): void;
}

function isErrorUtils(value: unknown): value is ErrorUtilsLike {
  return (
    typeof value === 'object' &&
    value !== null &&
    typeof Reflect.get(value, 'getGlobalHandler') === 'function' &&
    typeof Reflect.get(value, 'setGlobalHandler') === 'function'
  );
}

/** The part of Hermes' `HermesInternal` global that reports promises nobody caught. */
export interface RejectionTracker {
  enablePromiseRejectionTracker(options: {
    readonly allRejections: boolean;
    readonly onUnhandled: (id: number, rejection: unknown) => void;
    readonly onHandled: (id: number) => void;
  }): void;
}

function isRejectionTracker(value: unknown): value is RejectionTracker {
  return (
    typeof value === 'object' &&
    value !== null &&
    typeof Reflect.get(value, 'enablePromiseRejectionTracker') === 'function'
  );
}

declare const __DEV__: boolean | undefined;

function isDevelopment(): boolean {
  return typeof __DEV__ !== 'undefined' && __DEV__;
}

async function report(
  client: Pick<TelemetryClient, 'captureError'>,
  error: unknown,
  componentName: string,
): Promise<void> {
  try {
    await client.captureError(error, { componentName });
  } catch {
    // A client that fails must not keep the app from ending or raise an error reported again.
  }
}

const FATAL_REPORT_TIMEOUT_MS = 2_000;

function settledOrTimedOut(sending: Promise<void>): Promise<void> {
  return new Promise((resolve) => {
    const timer = setTimeout(resolve, FATAL_REPORT_TIMEOUT_MS);
    void sending.then(() => {
      clearTimeout(timer);
      resolve();
    });
  });
}

function installErrorUtils(
  client: Pick<TelemetryClient, 'captureError'>,
  errorUtils: unknown,
): () => void {
  if (!isErrorUtils(errorUtils)) {
    return () => undefined;
  }
  const previous = errorUtils.getGlobalHandler();
  let ending = false;
  errorUtils.setGlobalHandler((error, isFatal) => {
    if (isFatal !== true || isDevelopment()) {
      void report(client, error, isFatal === true ? 'fatal' : 'global');
      previous(error, isFatal);
      return;
    }
    if (ending) {
      return;
    }
    ending = true;
    void settledOrTimedOut(report(client, error, 'fatal')).then(() => {
      ending = false;
      previous(error, isFatal);
    });
  });
  return () => {
    errorUtils.setGlobalHandler(previous);
  };
}

function installRejectionTracker(
  client: Pick<TelemetryClient, 'captureError'>,
  hermes: unknown,
): () => void {
  if (isDevelopment() || !isRejectionTracker(hermes)) {
    return () => undefined;
  }
  let installed = true;
  hermes.enablePromiseRejectionTracker({
    allRejections: true,
    onUnhandled: (_id, rejection) => {
      if (installed) {
        void report(client, rejection, 'promise');
      }
    },
    onHandled: () => undefined,
  });
  return () => {
    installed = false;
  };
}

function hasWindowEvents(): boolean {
  return typeof Reflect.get(globalThis, 'addEventListener') === 'function';
}

/**
 * Reports every error that nobody caught. Returns a function that stops the reports.
 *
 * On a phone it reports what reaches React Native's global handler, then calls the previous handler,
 * so the red box and crash behaviour stay as they were. In a release build a fatal error ends the
 * app only after its report was sent, or after two seconds. A release build also reports promises
 * that nobody caught. A development build keeps React Native's own warning for them.
 *
 * In a web build it listens to `error` and `unhandledrejection` of the window.
 */
export function installNativeErrorHandlers(
  client: Pick<TelemetryClient, 'captureError'>,
  errorUtils: unknown = Reflect.get(globalThis, 'ErrorUtils'),
  hermes: unknown = Reflect.get(globalThis, 'HermesInternal'),
): () => void {
  if (Platform.OS === 'web') {
    return hasWindowEvents() ? installWebErrorHandlers(client) : () => undefined;
  }
  const uninstallErrorUtils = installErrorUtils(client, errorUtils);
  const uninstallRejectionTracker = installRejectionTracker(client, hermes);
  return () => {
    uninstallErrorUtils();
    uninstallRejectionTracker();
  };
}
