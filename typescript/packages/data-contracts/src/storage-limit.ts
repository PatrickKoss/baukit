import { withTimeLimit } from '@baukit/async';

const STORAGE_TIMEOUT_MS = 5000;

/** Rejects when the registry or the marker store does not answer, so it cannot hold up a deletion. */
export function limited<T>(work: Promise<T>): Promise<T> {
  return withTimeLimit(work, STORAGE_TIMEOUT_MS);
}
