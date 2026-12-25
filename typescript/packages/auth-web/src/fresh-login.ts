import { isRecord, parseJson } from '@baukit/type-guards';

import { authenticatedSince, type AuthorizationDemand } from './authorization-demand.js';

/** Remembers for every tab that somebody signed out, so the next sign-in asks for the password. */
export class FreshLogin {
  public constructor(
    private readonly storage: Storage,
    private readonly key: string,
  ) {}

  public require(now: number): void {
    this.storage.setItem(this.key, JSON.stringify({ signedOutAt: now }));
  }

  public confirm(): void {
    this.storage.removeItem(this.key);
  }

  public isRequired(): boolean {
    return this.storage.getItem(this.key) !== null;
  }

  /** `isAnsweredElsewhere` accepts a password that the person entered in another tab since the sign-out. */
  public demand(now: number, isAnsweredElsewhere: boolean): AuthorizationDemand {
    const raw = this.storage.getItem(this.key);
    if (raw === null) return {};
    const signedOutAt = isAnsweredElsewhere ? parseJson(raw, isRecord)?.['signedOutAt'] : undefined;
    return typeof signedOutAt === 'number'
      ? authenticatedSince(signedOutAt, now)
      : { prompt: 'login' };
  }
}
