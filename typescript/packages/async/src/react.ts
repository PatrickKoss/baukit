import { useCallback, useEffect, useRef, useState } from 'react';
import { runInBackground } from './background.js';

export type AsyncState<T> =
  | { readonly status: 'idle' }
  | { readonly status: 'running' }
  | { readonly status: 'failed'; readonly error: unknown }
  | { readonly status: 'done'; readonly value: T };

export type AsyncLoad<T> = (signal: AbortSignal) => Promise<T>;

export interface AsyncData<T> {
  readonly state: AsyncState<T>;
  /** The last value this `load` returned. It stays during a reload and after a failed one. */
  readonly latest: T | undefined;
  readonly reload: () => void;
}

/** How a `runAsync` call ended. `skipped` means an earlier run was still pending. */
export type AsyncOutcome<T> =
  | { readonly status: 'skipped' }
  | { readonly status: 'failed'; readonly error: unknown }
  | { readonly status: 'done'; readonly value: T };

export interface AsyncAction<Args extends readonly unknown[], T> {
  readonly state: AsyncState<T>;
  /** Starts the action. Does nothing while an earlier run is pending. */
  readonly run: (...args: Args) => void;
  /**
   * Starts the action like `run` and resolves with its outcome for a caller that needs it. It never
   * rejects: a failure is in the outcome and in `state`.
   */
  readonly runAsync: (...args: Args) => Promise<AsyncOutcome<T>>;
  /** Returns to `idle` and drops the result of a pending run. */
  readonly reset: () => void;
}

const IDLE = { status: 'idle' } as const;
const SKIPPED = { status: 'skipped' } as const;
const RUNNING = { status: 'running' } as const;

/** Reports how `work` ends to `onSettled`, also when `work` throws before it returns a promise. */
function settle<T>(work: () => Promise<T>, onSettled: (state: AsyncState<T>) => void): void {
  const run = async (): Promise<void> => {
    const value = await work();
    onSettled({ status: 'done', value });
  };
  runInBackground(run(), (error) => {
    onSettled({ status: 'failed', error });
  });
}

/**
 * Loads data on mount and again when `load` changes, so wrap `load` in `useCallback`. A new
 * function on every render loads forever. Pass `undefined` while there is nothing to load yet.
 */
export function useAsyncData<T>(load: AsyncLoad<T> | undefined): AsyncData<T> {
  const [attempt, setAttempt] = useState(0);
  const [settled, setSettled] = useState<{
    readonly load: AsyncLoad<T>;
    readonly attempt: number;
    readonly state: AsyncState<T>;
  }>();
  const [loaded, setLoaded] = useState<{ readonly load: AsyncLoad<T>; readonly value: T }>();

  useEffect(() => {
    if (load === undefined) return undefined;
    const controller = new AbortController();
    settle(
      () => load(controller.signal),
      (state) => {
        if (controller.signal.aborted) return;
        setSettled({ load, attempt, state });
        if (state.status === 'done') setLoaded({ load, value: state.value });
      },
    );
    return () => {
      controller.abort();
    };
  }, [load, attempt]);

  const reload = useCallback(() => {
    setAttempt((previous) => previous + 1);
  }, []);

  const isCurrent = settled?.load === load && settled?.attempt === attempt;
  const pending = load === undefined ? IDLE : RUNNING;
  return {
    state: isCurrent ? settled.state : pending,
    latest: loaded?.load === load ? loaded?.value : undefined,
    reload,
  };
}

/** Runs `action` on demand, one run at a time, and tracks how the last run ended. */
export function useAsyncAction<Args extends readonly unknown[], T>(
  action: (...args: Args) => Promise<T>,
): AsyncAction<Args, T> {
  const [state, setState] = useState<AsyncState<T>>(IDLE);
  const pending = useRef<symbol>(undefined);

  const start = useCallback(
    (args: Args, onOutcome: (outcome: AsyncOutcome<T>) => void) => {
      if (pending.current !== undefined) {
        onOutcome(SKIPPED);
        return;
      }
      const current = Symbol('run');
      pending.current = current;
      setState(RUNNING);
      settle(
        () => action(...args),
        (outcome) => {
          if (outcome.status === 'done' || outcome.status === 'failed') onOutcome(outcome);
          if (pending.current !== current) return;
          pending.current = undefined;
          setState(outcome);
        },
      );
    },
    [action],
  );

  const run = useCallback(
    (...args: Args) => {
      start(args, () => undefined);
    },
    [start],
  );

  const runAsync = useCallback(
    async (...args: Args) =>
      new Promise<AsyncOutcome<T>>((resolve) => {
        start(args, resolve);
      }),
    [start],
  );

  const reset = useCallback(() => {
    pending.current = undefined;
    setState(IDLE);
  }, []);

  return { state, run, runAsync, reset };
}
