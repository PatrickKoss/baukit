import type { ErasedProfile } from './scoped-lifecycle-contracts.js';

type Listener = (erased: ErasedProfile) => void;

/**
 * Carries erased profiles that are not signed in from the API runtime to `useSessionPersistence`. A
 * report that nobody listens to waits in memory for the next listener. Give each report the `profileId`
 * that the app passes to `useSessionPersistence`. Without it the partition that is still selected stays.
 */
export class ErasedProfileReports {
  readonly #listeners = new Set<Listener>();
  #waiting: readonly ErasedProfile[] = [];

  public readonly report = (erased: ErasedProfile): void => {
    if (this.#listeners.size === 0) this.#waiting = [...this.#waiting, erased];
    for (const listener of this.#listeners) listener(erased);
  };

  /** Returns a function that stops the listener. */
  public readonly subscribe = (listener: Listener): (() => void) => {
    this.#listeners.add(listener);
    const waiting = this.#waiting;
    this.#waiting = [];
    for (const erased of waiting) listener(erased);
    return () => {
      this.#listeners.delete(listener);
    };
  };
}
