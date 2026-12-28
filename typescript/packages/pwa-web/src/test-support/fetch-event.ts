import type { FetchLikeEvent, FetchLikeRequest } from '../fetch-handler.js';

type Listener<TResponse> = (event: FetchLikeEvent<FetchLikeRequest, TResponse>) => void;

export interface DispatchedFetch<TResponse> {
  /** Left out when the listener leaves the request to the browser. */
  readonly response: Promise<TResponse> | undefined;
  /** True while the browser must keep the worker alive for the event. */
  readonly keepsWorkerAlive: () => boolean;
}

/** Dispatches as a browser does, which refuses `respondWith` and `waitUntil` after the listener returned. */
export function dispatchFetch<TResponse>(
  listener: Listener<TResponse>,
  request: FetchLikeRequest,
): DispatchedFetch<TResponse> {
  let isDispatching = true;
  let running = 0;
  let response: Promise<TResponse> | undefined;
  const extend = (work: Promise<unknown>): void => {
    if (!isDispatching) throw new DOMException('The event is over.', 'InvalidStateError');
    running += 1;
    const end = () => {
      running -= 1;
    };
    work.then(end, end);
  };
  listener({
    request,
    respondWith: (answer) => {
      extend(answer);
      response = answer;
    },
    waitUntil: extend,
  });
  isDispatching = false;
  return { response, keepsWorkerAlive: () => running > 0 };
}

export function dispatch<TResponse>(
  listener: Listener<TResponse>,
  request: FetchLikeRequest,
): Promise<TResponse> | undefined {
  return dispatchFetch(listener, request).response;
}
