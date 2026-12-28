import { suiteErrorCode, suiteErrorDetails, type SuiteErrorDetails } from './api.js';

export interface SuiteFailure {
  readonly code: string;
  readonly details?: SuiteErrorDetails;
  /**
   * How long the server asked to wait, counted from its answer. It comes from the `retryAfterMs`
   * of an `ApiError` or `HttpError` of `@baukit/api-runtime` and is absent when the answer named no wait.
   */
  readonly retryAfterMs?: number;
}

function suiteRetryAfterMs(error: unknown): number | undefined {
  if (!(error instanceof Error) || !('retryAfterMs' in error)) return undefined;
  return typeof error.retryAfterMs === 'number' ? error.retryAfterMs : undefined;
}

export function suiteFailure(error: unknown): SuiteFailure {
  const details = suiteErrorDetails(error);
  const retryAfterMs = suiteRetryAfterMs(error);
  return {
    code: suiteErrorCode(error),
    ...(details === undefined ? {} : { details }),
    ...(retryAfterMs === undefined ? {} : { retryAfterMs }),
  };
}
