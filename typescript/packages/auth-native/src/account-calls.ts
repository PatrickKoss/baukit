import { createCallQueue } from '@baukit/async';

import type { AccountSession } from './account-session.js';

/** Gives one service to one account at a time and runs its calls in order. The last account wins. */
export class AccountCalls {
  readonly #enqueue = createCallQueue();
  #owner: AccountSession | undefined;

  public claim(account: AccountSession): void {
    this.#owner = account;
  }

  /** Skips the call when its turn comes after a release, another claim or the end of the session. */
  public run(account: AccountSession, call: () => Promise<void>): Promise<void> {
    return this.#enqueue(async () => {
      if (this.#owner === account && account.isCurrent()) await call();
    });
  }

  /** Runs `call` after the earlier calls of an account whose session ended. Does nothing while the owner is signed in. */
  public async releaseEnded(call: () => Promise<void>): Promise<void> {
    if (this.#owner?.isCurrent() === true) return;
    this.#owner = undefined;
    await this.#enqueue(call);
  }

  /** Runs `call` after the account's earlier calls. Does nothing when another account owns the service. */
  public async release(account: AccountSession, call: () => Promise<void>): Promise<void> {
    if (this.#owner !== undefined && this.#owner !== account) return;
    this.#owner = undefined;
    await this.#enqueue(call);
  }
}
