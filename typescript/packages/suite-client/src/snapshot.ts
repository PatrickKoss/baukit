/** A value with listeners, in the shape `useSyncExternalStore` reads. */
export class Snapshot<T extends object> {
  #value: T;
  readonly #listeners = new Set<() => void>();

  public constructor(initial: T) {
    this.#value = initial;
  }

  public readonly get = (): T => this.#value;

  public readonly subscribe = (listener: () => void): (() => void) => {
    this.#listeners.add(listener);
    return () => {
      this.#listeners.delete(listener);
    };
  };

  public update(change: Partial<T>): void {
    this.#value = { ...this.#value, ...change };
    for (const listener of this.#listeners) listener();
  }
}
