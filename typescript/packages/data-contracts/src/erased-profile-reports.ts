import type { ErasedProfile } from './scoped-lifecycle-contracts.js';

/** Carries erased profiles that are not signed in from the API runtime to `useSessionPersistence`. */
export class ErasedProfileReports {
  readonly #listeners = new Set<(erased: ErasedProfile) => void>();

  public readonly report = (erased: ErasedProfile): void => {
    for (const listener of this.#listeners) listener(erased);
  };

  /** Returns a function that stops the listener. */
  public readonly subscribe = (listener: (erased: ErasedProfile) => void): (() => void) => {
    this.#listeners.add(listener);
    return () => {
      this.#listeners.delete(listener);
    };
  };
}
