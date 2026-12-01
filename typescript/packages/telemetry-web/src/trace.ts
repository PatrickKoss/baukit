const TRACE_ID_BYTES = 16;
const SPAN_ID_BYTES = 8;
const BYTE_MAX = 256;
const HEX_RADIX = 16;
const DEFAULT_REMEMBERED_REQUESTS = 64;

/** Returns `length` random bytes. */
export type RandomBytes = (length: number) => Uint8Array;

/** Uses `crypto.getRandomValues` when the runtime has it. Trace ids are not secrets. */
export const defaultRandomBytes: RandomBytes = (length) => {
  const bytes = new Uint8Array(length);
  const crypto = globalThis.crypto as Crypto | undefined;
  if (crypto !== undefined && typeof crypto.getRandomValues === 'function') {
    return crypto.getRandomValues(bytes);
  }
  return bytes.map(() => Math.floor(Math.random() * BYTE_MAX));
};

function hex(bytes: Uint8Array): string {
  return Array.from(bytes, (byte) => byte.toString(HEX_RADIX).padStart(2, '0')).join('');
}

function nonZeroHex(randomBytes: RandomBytes, length: number): string {
  const value = hex(randomBytes(length));
  return /^0+$/.test(value) ? `${value.slice(0, -1)}1` : value;
}

/** A W3C trace id and span id pair. */
export interface TraceIds {
  readonly traceId: string;
  readonly spanId: string;
}

export function newTraceIds(randomBytes: RandomBytes): TraceIds {
  return {
    traceId: nonZeroHex(randomBytes, TRACE_ID_BYTES),
    spanId: nonZeroHex(randomBytes, SPAN_ID_BYTES),
  };
}

export function traceparent(ids: TraceIds): string {
  return `00-${ids.traceId}-${ids.spanId}-01`;
}

/** Remembers the trace id of recent requests by request id, in memory only. */
export class RequestTraces {
  readonly #traces = new Map<string, string>();

  constructor(private readonly capacity = DEFAULT_REMEMBERED_REQUESTS) {}

  remember(requestId: string, traceId: string): void {
    this.#traces.delete(requestId);
    this.#traces.set(requestId, traceId);
    if (this.#traces.size > this.capacity) {
      const oldest = this.#traces.keys().next();
      if (oldest.done !== true) {
        this.#traces.delete(oldest.value);
      }
    }
  }

  traceId(requestId: string): string | undefined {
    return this.#traces.get(requestId);
  }
}
