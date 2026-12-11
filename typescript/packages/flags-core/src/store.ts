import { failed, matchesType, type FlagEvaluation, type FlagValue } from './types.js';

/**
 * Flag values held in memory, never in browser storage. The server renders the first values into
 * the page; `replace` swaps in newer ones from an OFREP refresh.
 */
export interface FlagStore {
  evaluate<T extends FlagValue>(key: string, fallback: T): FlagEvaluation<T>;
  replace(values: Readonly<Record<string, FlagValue>>): void;
  readonly subscribe: (listener: () => void) => () => void;
  /** Changes on every `replace`, for `useSyncExternalStore`. */
  readonly version: () => number;
}

export function createFlagStore(bootstrap: Readonly<Record<string, FlagValue>> = {}): FlagStore {
  let values = new Map<string, FlagValue>(Object.entries(bootstrap));
  let version = 0;
  const listeners = new Set<() => void>();

  return {
    evaluate(key, fallback) {
      if (!values.has(key)) return failed(key, fallback, 'FLAG_NOT_FOUND');
      const value = values.get(key);
      if (!matchesType(value, fallback)) return failed(key, fallback, 'TYPE_MISMATCH');
      return { key, value, reason: 'CACHED' };
    },
    replace(next) {
      values = new Map(Object.entries(next));
      version += 1;
      for (const listener of listeners) listener();
    },
    subscribe: (listener) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    version: () => version,
  };
}
