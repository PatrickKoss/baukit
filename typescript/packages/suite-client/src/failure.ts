import { suiteErrorCode, suiteErrorDetails, type SuiteErrorDetails } from './api.js';

export interface SuiteFailure {
  readonly code: string;
  readonly details?: SuiteErrorDetails;
}

export function suiteFailure(error: unknown): SuiteFailure {
  const details = suiteErrorDetails(error);
  return { code: suiteErrorCode(error), ...(details === undefined ? {} : { details }) };
}
