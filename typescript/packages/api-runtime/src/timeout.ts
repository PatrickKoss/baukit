/** A signal that aborts when the parent aborts or the timeout elapses. */
export interface AttemptSignal {
  readonly signal: AbortSignal;
  timedOut(): boolean;
  /**
   * Stops the timeout. With `AbortSignal.any` the signal keeps following the parent, so a caller
   * abort still reaches the body. Without it the parent link ends here too.
   */
  dispose(): void;
}

interface ParentLink {
  readonly signal: AbortSignal;
  unlink(): void;
}

type AnySignal = (signals: AbortSignal[]) => AbortSignal;

/** Links the caller's signal with a per-attempt timeout. */
export function attemptSignal(parent: AbortSignal, timeoutMs: number | null): AttemptSignal {
  if (timeoutMs === null) {
    return { signal: parent, timedOut: () => false, dispose: () => undefined };
  }
  const timeout = new AbortController();
  let expired = false;
  const timer = globalThis.setTimeout(() => {
    expired = true;
    timeout.abort(new Error('API request timed out'));
  }, timeoutMs);
  const link = linkParent(parent, timeout);
  return {
    signal: link.signal,
    timedOut: () => expired,
    dispose: () => {
      globalThis.clearTimeout(timer);
      link.unlink();
    },
  };
}

function linkParent(parent: AbortSignal, timeout: AbortController): ParentLink {
  // Runtime probe: React Native and older runtimes lack `AbortSignal.any` despite the DOM lib typing.
  const signalType: { readonly any?: AnySignal } = AbortSignal;
  if (typeof signalType.any === 'function') {
    return { signal: signalType.any([parent, timeout.signal]), unlink: () => undefined };
  }
  const forward = (): void => {
    timeout.abort(parent.reason);
  };
  if (parent.aborted) {
    forward();
    return { signal: timeout.signal, unlink: () => undefined };
  }
  parent.addEventListener('abort', forward, { once: true });
  return {
    signal: timeout.signal,
    unlink: () => {
      parent.removeEventListener('abort', forward);
    },
  };
}
