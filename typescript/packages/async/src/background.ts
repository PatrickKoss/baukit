/** Runs `promise` without awaiting it and hands a rejection to `onError`. */
export function runInBackground(
  promise: Promise<unknown>,
  onError: (error: unknown) => void,
): void {
  void promise.catch(onError);
}

/** The part of a `@baukit/telemetry-web` or `@baukit/telemetry-native` client this package needs. */
export interface IgnoredFailureClient {
  readonly level: () => string;
  readonly captureError: (
    error: unknown,
    context: { readonly componentName: string },
  ) => Promise<void>;
}

let reporter: IgnoredFailureClient | undefined;

/**
 * Sends failures passed to `ignoreFailure` to `client` while its level is `debug`.
 * Returns a function that stops it. A later call replaces the client.
 */
export function reportIgnoredFailures(client: IgnoredFailureClient): () => void {
  reporter = client;
  return () => {
    if (reporter === client) reporter = undefined;
  };
}

async function report(error: unknown, reason: string): Promise<void> {
  if (reporter?.level() !== 'debug') return;
  await reporter.captureError(error, { componentName: reason });
}

/**
 * Resolves to the promise's value, or to `undefined` when it rejects.
 * `reason` is a fixed text that says why the failure does not matter. It is sent to telemetry, so
 * it must not contain user data.
 */
export async function ignoreFailure<T>(
  promise: Promise<T>,
  reason: string,
): Promise<T | undefined> {
  try {
    return await promise;
  } catch (error) {
    runInBackground(report(error, reason), () => {
      // A lost report must not raise an error of its own.
    });
    return undefined;
  }
}
