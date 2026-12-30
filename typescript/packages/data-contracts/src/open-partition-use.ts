import type { LifecycleState } from './lifecycle-state.js';
import type { ClosableScopedPersistence } from './scoped-lifecycle-contracts.js';

const CHECK_INTERVAL_MS = 60_000;
const RENEWAL_AGE_MS = 86_400_000;

interface OpenPartitionUseOptions<TPersistence extends ClosableScopedPersistence> {
  readonly state: LifecycleState<TPersistence>;
  readonly now: () => number;
  readonly renew: () => Promise<void>;
}

/** Keeps a timer from holding a Node process open. Browsers and phones return a number. */
function release(timer: unknown): void {
  if (typeof timer !== 'object' || timer === null) return;
  const unref: unknown = Reflect.get(timer, 'unref');
  if (typeof unref === 'function') Reflect.apply(unref, timer, []);
}

/**
 * Renews the recorded use of the open partition once a day, so that no other tab purges it as unused. Each
 * check compares the clock, because timers stop while the device sleeps.
 */
export function renewUseWhileOpen<TPersistence extends ClosableScopedPersistence>({
  state,
  now,
  renew,
}: OpenPartitionUseOptions<TPersistence>): void {
  let timer: ReturnType<typeof setInterval> | undefined;
  let usedAt = 0;
  const check = (): void => {
    if (Math.abs(now() - usedAt) < RENEWAL_AGE_MS) return;
    usedAt = now();
    void renew();
  };
  state.subscribe(() => {
    if (state.current.status !== 'ready') {
      clearInterval(timer);
      timer = undefined;
    } else if (timer === undefined) {
      usedAt = now();
      timer = setInterval(check, CHECK_INTERVAL_MS);
      release(timer);
    }
  });
}
