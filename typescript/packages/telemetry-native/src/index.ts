import type { TelemetryClient } from '@baukit/telemetry-web/core';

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

/**
 * Reports every error that reaches React Native's global handler, then calls the previous
 * handler so the red box and crash behaviour stay as they were. Returns a function that
 * restores the previous handler. Does nothing when `ErrorUtils` is missing.
 */
export function installNativeErrorHandlers(
  client: Pick<TelemetryClient, 'captureError'>,
  errorUtils: unknown = Reflect.get(globalThis, 'ErrorUtils'),
): () => void {
  if (!isErrorUtils(errorUtils)) {
    return () => undefined;
  }
  const previous = errorUtils.getGlobalHandler();
  errorUtils.setGlobalHandler((error, isFatal) => {
    void client.captureError(error, { componentName: isFatal === true ? 'fatal' : 'global' });
    previous(error, isFatal);
  });
  return () => {
    errorUtils.setGlobalHandler(previous);
  };
}
