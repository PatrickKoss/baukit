import type { PreferenceKey } from './definitions.js';

/** One read or write of the store. A read has an empty patch. */
export interface StoreCall<TValues extends object> {
  readonly startedAt: number;
  readonly patch: Partial<TValues>;
  readonly settled: Promise<void>;
  readonly settle: () => void;
}

const NEVER = 0;

/**
 * The preference values while reads and writes of the store overlap. An answer holds every key, but
 * it can be older than another answer or than a write that finished meanwhile. So each key takes
 * its value from the last write to it, or from the newest answer that no write to it overlapped.
 */
export class OverlappingValues<TValues extends object> {
  #stored: TValues;
  #pending: readonly StoreCall<TValues>[] = [];
  #clock = NEVER;
  readonly #validFrom = new Map<PreferenceKey<TValues>, number>();
  readonly #lastWrite = new Map<PreferenceKey<TValues>, number>();

  constructor(stored: TValues) {
    this.#stored = stored;
  }

  /** The values that the store answered. */
  get stored(): TValues {
    return this.#stored;
  }

  /** The stored values with every write that has no answer yet. */
  get optimistic(): TValues {
    return this.#pending.reduce<TValues>(
      (values, { patch }) => ({ ...values, ...patch }),
      this.#stored,
    );
  }

  start(patch: Partial<TValues> = {}): StoreCall<TValues> {
    this.#clock += 1;
    let settle: () => void = () => undefined;
    const settled = new Promise<void>((resolve) => {
      settle = resolve;
    });
    const call = { startedAt: this.#clock, patch, settled, settle };
    this.#pending = [...this.#pending, call];
    return call;
  }

  /** Settles after every earlier write to a key of this write. `undefined` when there is none. */
  turnOf(write: StoreCall<TValues>): Promise<unknown> | undefined {
    const earlier = this.#pending.filter(
      ({ startedAt, patch }) =>
        startedAt < write.startedAt &&
        Object.keys(patch).some((key) => Object.hasOwn(write.patch, key)),
    );
    return earlier.length === 0 ? undefined : Promise.all(earlier.map(({ settled }) => settled));
  }

  succeed(call: StoreCall<TValues>, answer: TValues): void {
    this.fail(call);
    const { startedAt, patch } = call;
    const stored = { ...this.#stored };
    this.#clock += 1;
    for (const key of Object.keys(answer) as PreferenceKey<TValues>[]) {
      const isWrite = Object.hasOwn(patch, key);
      const newest = (isWrite ? this.#lastWrite : this.#validFrom).get(key) ?? NEVER;
      if (isWrite) this.#validFrom.set(key, this.#clock);
      if (newest > startedAt) continue;
      stored[key] = answer[key];
      if (isWrite) this.#lastWrite.set(key, startedAt);
      else this.#validFrom.set(key, startedAt);
    }
    this.#stored = stored;
  }

  /** Goes back to `defaults` after a failed read, except for a value that is newer than the read. */
  failRead(read: StoreCall<TValues>, defaults: TValues): void {
    this.fail(read);
    const stored = { ...this.#stored };
    for (const key of Object.keys(defaults) as PreferenceKey<TValues>[]) {
      if ((this.#validFrom.get(key) ?? NEVER) < read.startedAt) stored[key] = defaults[key];
    }
    this.#stored = stored;
  }

  fail(call: StoreCall<TValues>): void {
    this.#pending = this.#pending.filter((pending) => pending !== call);
    call.settle();
  }

  /** Whether the stored value of `key` comes from this write and not from a later one. */
  isLastWrite(call: StoreCall<TValues>, key: PreferenceKey<TValues>): boolean {
    return this.#lastWrite.get(key) === call.startedAt;
  }
}
