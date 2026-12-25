import { decideReportedFile } from './cache-strategy.js';
import {
  cacheFirst,
  createCacheAccess,
  type FetchLikeRequest,
  type FetchListenerOptions,
} from './fetch-handler.js';
import { readLoadedFiles } from './loaded-files-message.js';
import type { FetchLikeResponse } from './response-storage.js';

/** The part of a service worker's `ExtendableMessageEvent` that the listener uses. */
export interface LoadedFilesEvent {
  readonly data: unknown;
  waitUntil(work: Promise<unknown>): void;
}

/** The options of the `fetch` listener, so both store the same files in the same caches. */
export interface LoadedFilesListenerOptions<
  TRequest extends FetchLikeRequest,
  TResponse extends FetchLikeResponse,
> extends FetchListenerOptions<TRequest, TResponse> {
  readonly newRequest: (address: string) => TRequest;
  /** Takes over the open pages: `() => self.clients.claim()`. */
  readonly claimPages: () => Promise<void>;
}

/**
 * Returns the `message` listener of a service worker for the reports of `reportLoadedFiles`. It
 * stores the static files and `storedPaths` of the app that the cache misses and claims the pages.
 * It ignores every other message, so a worker can add listeners of its own.
 */
export function createLoadedFilesListener<
  TRequest extends FetchLikeRequest,
  TResponse extends FetchLikeResponse,
>(options: LoadedFilesListenerOptions<TRequest, TResponse>): (event: LoadedFilesEvent) => void {
  const { ports, newRequest, claimPages, onRevalidateError, ...strategyOptions } = options;
  const reportError = (error: unknown): void => {
    onRevalidateError?.(error);
  };
  const cacheFor = createCacheAccess(
    { ...ports, cloneResponse: (response: TResponse) => response },
    reportError,
  );

  const storeMissing = async (address: string): Promise<void> => {
    const decision = decideReportedFile(address, strategyOptions);
    if (decision !== undefined) {
      await cacheFirst(cacheFor(newRequest(address), decision));
    }
  };

  return (event) => {
    const addresses = readLoadedFiles(event.data);
    if (addresses === undefined) return;
    const stored = addresses.map((address) => storeMissing(address).catch(reportError));
    event.waitUntil(Promise.all([claimPages().catch(reportError), ...stored]));
  };
}
