import { SyncTransportError } from '../error.js';

export function requireRunning(signal: AbortSignal): void {
  if (signal.aborted) throw abortedRun();
}

/** The scheduler doesn't retry a run that somebody ended on purpose. */
export function abortedRun(): SyncTransportError {
  return new SyncTransportError('The run of the stored requests was aborted.', false);
}
