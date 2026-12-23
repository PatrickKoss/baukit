import type { TelemetryClient } from './client.js';
import { sendReport } from './send-report.js';

export {
  AppErrorBoundary,
  FailureScreen,
  type AppErrorBoundaryProps,
  type FailureScreenProps,
} from './app-error-boundary.js';
export * from './core.js';

/** The part of `window` the handlers attach to. */
export type ErrorEventTarget = Pick<Window, 'addEventListener' | 'removeEventListener'>;

/** Reports `error` and `unhandledrejection` events. Returns a function that removes the listeners. */
export function installWebErrorHandlers(
  client: Pick<TelemetryClient, 'captureError'>,
  target: ErrorEventTarget = window,
): () => void {
  const onError = (event: ErrorEvent): void => {
    void sendReport(() => client.captureError(event.error));
  };
  const onRejection = (event: PromiseRejectionEvent): void => {
    void sendReport(() => client.captureError(event.reason));
  };
  target.addEventListener('error', onError);
  target.addEventListener('unhandledrejection', onRejection);
  return () => {
    target.removeEventListener('error', onError);
    target.removeEventListener('unhandledrejection', onRejection);
  };
}
