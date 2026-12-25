import { readAccountHint, type AccountHint } from './browser-session-support.js';

/**
 * The last account of a vendor SDK, kept in localStorage without a token. The SDK names nobody while its
 * server cannot be reached, so this tells an outage from a browser in which nobody signed in.
 */
export class VendorAccount {
  private readonly key: string;

  public constructor(prefix: string) {
    this.key = `${prefix}:account`;
  }

  public read(): AccountHint | undefined {
    return this.access((storage) => readAccountHint(storage.getItem(this.key)));
  }

  public save(subject: string): void {
    if (this.read()?.subject === subject) return;
    this.access((storage) => {
      storage.setItem(this.key, JSON.stringify({ subject, signedInAt: Date.now() }));
    });
  }

  public forget(): void {
    this.access((storage) => {
      storage.removeItem(this.key);
    });
  }

  /** Calls back when another tab writes to the storage. */
  public subscribe(listener: () => void): void {
    this.access(() => {
      window.addEventListener('storage', listener);
    });
  }

  private access<T>(run: (storage: Storage) => T): T | undefined {
    try {
      return run(window.localStorage);
    } catch {
      // A browser that blocks storage only loses the name of the account during an outage.
      return undefined;
    }
  }
}
