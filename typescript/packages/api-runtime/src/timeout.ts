/** A signal that aborts when the parent aborts or the timeout elapses. */
export interface AttemptSignal {
  readonly signal: AbortSignal;
  timedOut(): boolean;
  /** Stops the timeout but keeps forwarding the parent's abort. */
  stopTimer(): void;
  /** Stops the timeout and the parent link. */
  dispose(): void;
}

/**
 * Links the caller's signal with a per-attempt timeout.
 *
 * `AbortSignal.any` is missing on React Native, so the two sources are linked by hand.
 */
export function attemptSignal(parent: AbortSignal, timeoutMs: number | null): AttemptSignal {
  if (timeoutMs === null) {
    return {
      signal: parent,
      timedOut: () => false,
      stopTimer: () => undefined,
      dispose: () => undefined,
    };
  }
  const controller = new AbortController();
  let expired = false;
  const onParentAbort = (): void => {
    controller.abort(parent.reason);
  };
  const timer = globalThis.setTimeout(() => {
    expired = true;
    controller.abort(new Error('API request timed out'));
  }, timeoutMs);
  if (parent.aborted) {
    onParentAbort();
  } else {
    parent.addEventListener('abort', onParentAbort, { once: true });
  }
  return {
    signal: controller.signal,
    timedOut: () => expired,
    stopTimer: () => {
      globalThis.clearTimeout(timer);
    },
    dispose: () => {
      globalThis.clearTimeout(timer);
      parent.removeEventListener('abort', onParentAbort);
    },
  };
}

const NULL_BODY_STATUSES = new Set([101, 103, 204, 205, 304]);

let streamBodySupport:
  { readonly responseType: typeof Response; readonly supported: boolean } | undefined;

/** React Native's `Response` polyfill turns a stream body into the text "[object ReadableStream]". */
function responseCarriesStreams(): boolean {
  const responseType = globalThis.Response;
  if (streamBodySupport?.responseType !== responseType) {
    streamBodySupport = { responseType, supported: probeStreamBody(responseType) };
  }
  return streamBodySupport.supported;
}

function probeStreamBody(responseType: typeof Response): boolean {
  try {
    return new responseType(new ReadableStream()).body instanceof ReadableStream;
  } catch {
    return false;
  }
}

/**
 * Returns `response` with a body that calls `release` once it is read to the end, cancelled or
 * errored. Without a stream body, for a status that cannot carry one, or where the global
 * `Response` cannot hold a stream body, `release` runs at once.
 */
export function releaseAfterBody(response: Response, release: () => void): Response {
  const body = response.body;
  if (
    !body ||
    typeof ReadableStream === 'undefined' ||
    NULL_BODY_STATUSES.has(response.status) ||
    !responseCarriesStreams()
  ) {
    release();
    return response;
  }
  const reader = body.getReader();
  const releasing = new ReadableStream<Uint8Array>(
    {
      async pull(controller) {
        try {
          const chunk = await reader.read();
          if (chunk.done) {
            release();
            controller.close();
            return;
          }
          controller.enqueue(chunk.value);
        } catch (cause) {
          release();
          controller.error(cause);
        }
      },
      cancel(reason) {
        release();
        return reader.cancel(reason);
      },
    },
    { highWaterMark: 0 },
  );
  const wrapped = new Response(releasing, {
    status: response.status,
    statusText: response.statusText,
    headers: response.headers,
  });
  for (const key of ['url', 'redirected', 'type'] as const) {
    Object.defineProperty(wrapped, key, { value: response[key] });
  }
  return wrapped;
}
