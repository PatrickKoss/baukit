import { AccountCalls } from './account-calls.js';
import type { AccountSession } from './account-session.js';

/** The identity calls of an analytics client, such as the one from `@baukit/analytics-core`. */
export interface AnalyticsIdentityPort {
  identify(userId: string): void;
  reset(): void;
}

/** Keeps the analytics identity on the account that asked last, however long the client loads. */
export class AccountAnalytics {
  readonly #calls = new AccountCalls();
  readonly #load: () => Promise<AnalyticsIdentityPort>;

  public constructor(load: () => Promise<AnalyticsIdentityPort>) {
    this.#load = load;
  }

  public async identify(account: AccountSession, userId: string = account.subject): Promise<void> {
    this.#calls.claim(account);
    const client = await this.#load();
    await this.#calls.run(account, () => {
      client.identify(userId);
      return Promise.resolve();
    });
  }

  /** Does nothing when another account has identified since. */
  public reset(account: AccountSession): Promise<void> {
    return this.#calls.release(account, async () => {
      (await this.#load()).reset();
    });
  }
}
