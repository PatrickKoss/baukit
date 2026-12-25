import { hasErrorCode } from '@baukit/type-guards';

import {
  readConsents,
  storeConsent,
  type ConsentRecord,
  type ConsentRequestInit,
} from './consent-api.js';
import { ConsentLedger, type AccountConsentStorage } from './consent-ledger.js';
import type { ApiRequestInit, FetchImplementation } from './index.js';

export type { AccountConsentStorage } from './consent-ledger.js';

export type AnalyticsConsent = 'unknown' | 'granted' | 'denied';

/** The part of `AnalyticsClient` from `@baukit/analytics-core` that consent controls. */
export interface ConsentedAnalytics {
  readonly consent: AnalyticsConsent;
  setConsent(consent: AnalyticsConsent): void;
  identify(userId: string): void;
  reset(): void;
}

/**
 * - `policy_changed`: the stored choice is for an older privacy policy, so ask again.
 * - `global_privacy_control`: the API withdrew consent because the browser sent `Sec-GPC: 1`.
 * - `not_saved`: the API did not confirm the choice or could not be read.
 */
export type ConsentNotice = 'policy_changed' | 'global_privacy_control' | 'not_saved';

export interface AccountConsentSnapshot {
  readonly consent: AnalyticsConsent;
  readonly notice: ConsentNotice | undefined;
  /** True until the first read of a signed-in account's choice ends. Show no choice before that. */
  readonly loading: boolean;
}

/** `confirming` is a signed-in session whose account the API has not confirmed yet. */
export type ConsentSubject =
  | { readonly status: 'visitor' }
  | { readonly status: 'confirming' }
  | { readonly status: 'account'; readonly id: string };

/** The subject for a sign-in state whose account ID may still be loading. */
export function consentSubject(signedIn: boolean, accountId: string | undefined): ConsentSubject {
  if (!signedIn) return { status: 'visitor' };
  return accountId === undefined ? { status: 'confirming' } : { status: 'account', id: accountId };
}

export interface AccountConsentOptions {
  readonly analytics: ConsentedAnalytics;
  readonly fetch: FetchImplementation;
  readonly storage: AccountConsentStorage;
  readonly storageKey: string;
  /** Defaults to `analytics`. */
  readonly purpose?: string;
}

/** Holds a refusal that no account has taken yet. The next confirmed account gets it. */
const UNCONFIRMED_ACCOUNT = '';

interface AccountSession {
  readonly account: string;
  readonly abort: AbortController;
  policyVersion: string | null;
  /** Counts choices, so the answer to an older one cannot replace a newer one. */
  choices: number;
  queue: Promise<void>;
}

/**
 * Keeps analytics consent equal to the signed-in account's record at `/me/consents`. Analytics
 * runs only after the API confirmed a grant in this session. A withdrawal applies at once and is
 * kept on the device until the API has it.
 */
export class AccountConsent {
  readonly #analytics: ConsentedAnalytics;
  readonly #fetch: FetchImplementation;
  readonly #purpose: string;
  readonly #ledger: ConsentLedger;
  readonly #listeners = new Set<() => void>();
  #subject: ConsentSubject = { status: 'visitor' };
  #session: AccountSession | undefined;
  #snapshot: AccountConsentSnapshot;

  public constructor(options: AccountConsentOptions) {
    this.#analytics = options.analytics;
    this.#fetch = options.fetch;
    this.#purpose = options.purpose ?? 'analytics';
    this.#ledger = new ConsentLedger(options.storage, options.storageKey);
    this.#snapshot = { consent: options.analytics.consent, notice: undefined, loading: false };
    if (this.#ledger.owner !== null && options.analytics.consent === 'granted') {
      this.#apply('unknown');
    }
  }

  /** For `useSyncExternalStore`. */
  public readonly subscribe = (listener: () => void): (() => void) => {
    this.#listeners.add(listener);
    return () => {
      this.#listeners.delete(listener);
    };
  };

  /** For `useSyncExternalStore`. */
  public readonly getSnapshot = (): AccountConsentSnapshot => this.#snapshot;

  /** Call this whenever sign-in state changes. Resolves once the account's choice applies. */
  public follow(subject: ConsentSubject): Promise<void> {
    if (subject.status === 'account' && this.#session?.account === subject.id) {
      return this.#session.queue;
    }
    const heldByVisitor = this.#subject.status === 'visitor' && this.#ledger.owner === null;
    this.#session?.abort.abort();
    this.#session = undefined;
    this.#subject = subject;
    if (subject.status === 'visitor') {
      this.#releaseAccountConsent(heldByVisitor);
      return Promise.resolve();
    }
    if (heldByVisitor) this.#keepVisitorRefusal();
    this.#claimConsent(subject.status === 'account' ? subject.id : UNCONFIRMED_ACCOUNT);
    return subject.status === 'account' ? this.#startSession(subject.id) : Promise.resolve();
  }

  /**
   * Reads the account's choice again, for example when the app returns to the foreground. Pass
   * `passNetworkHold: true` when a person pressed a button for it.
   */
  public refresh(options: Pick<ApiRequestInit, 'passNetworkHold'> = {}): Promise<void> {
    const session = this.#session;
    if (session === undefined) return Promise.resolve();
    const init = { ...options, signal: session.abort.signal };
    return this.#enqueue(session, () => this.#load(session, init));
  }

  /**
   * Any choice other than `granted` withdraws consent. Resolves once the API answered. A person makes
   * the choice, so its requests pass the hold after network failures.
   */
  public choose(choice: AnalyticsConsent): Promise<void> {
    const session = this.#session;
    if (session === undefined) {
      this.#chooseWithoutAccount(choice);
      return Promise.resolve();
    }
    session.choices += 1;
    const init = { passNetworkHold: true, signal: session.abort.signal };
    if (choice === 'granted') {
      const { choices, policyVersion } = session;
      return this.#enqueue(session, () => this.#grant(session, init, choices, policyVersion));
    }
    this.#ledger.addWithdrawal({
      account: session.account,
      policyVersion: session.policyVersion,
    });
    this.#apply('denied');
    return this.#enqueue(session, () => this.#load(session, init));
  }

  /** Drops what the device keeps about an erased account. */
  public forget(account: string): void {
    this.#ledger.removeWithdrawal(account);
  }

  /** Clears an account's grant and identity. A refusal that no account has taken stays. */
  #releaseAccountConsent(heldByVisitor: boolean): void {
    const refused = this.#ledger.withdrawal(UNCONFIRMED_ACCOUNT) !== undefined;
    const visitorConsent = heldByVisitor ? this.#analytics.consent : 'unknown';
    this.#apply(refused ? 'denied' : visitorConsent);
    if (heldByVisitor) return;
    this.#analytics.reset();
    this.#ledger.setOwner(null);
  }

  #keepVisitorRefusal(): void {
    if (this.#analytics.consent !== 'denied') return;
    this.#ledger.addWithdrawal({ account: UNCONFIRMED_ACCOUNT, policyVersion: null });
  }

  /** Stops analytics until the API confirms a grant, and takes over an open refusal. */
  #claimConsent(account: string): void {
    this.#ledger.moveWithdrawal(UNCONFIRMED_ACCOUNT, account);
    this.#ledger.setOwner(account);
    const refused = this.#ledger.withdrawal(account) !== undefined;
    this.#apply(refused ? 'denied' : 'unknown', undefined, !refused);
  }

  #startSession(account: string): Promise<void> {
    this.#session = {
      account,
      abort: new AbortController(),
      policyVersion: null,
      choices: 0,
      queue: Promise.resolve(),
    };
    return this.refresh();
  }

  #chooseWithoutAccount(choice: AnalyticsConsent): void {
    if (choice !== 'granted') {
      this.#ledger.addWithdrawal({ account: UNCONFIRMED_ACCOUNT, policyVersion: null });
      this.#apply('denied');
    } else if (this.#subject.status === 'visitor') {
      this.#ledger.removeWithdrawal(UNCONFIRMED_ACCOUNT);
      this.#apply('granted');
    } else {
      this.#apply(this.#snapshot.consent, 'not_saved');
    }
  }

  #enqueue(session: AccountSession, task: () => Promise<void>): Promise<void> {
    session.queue = session.queue.then(async () => {
      if (!this.#isCurrent(session)) return;
      try {
        await task();
      } catch {
        if (this.#isCurrent(session)) this.#apply(this.#snapshot.consent, 'not_saved');
      }
    });
    return session.queue;
  }

  async #load(
    session: AccountSession,
    init: ConsentRequestInit,
    refusal?: ConsentNotice,
  ): Promise<void> {
    const state = await readConsents(this.#fetch, init);
    if (!this.#isCurrent(session)) return;
    session.policyVersion = state.policyVersion;
    const record = this.#record(state.consents);
    if (this.#ledger.withdrawal(session.account) === undefined) {
      this.#applyRecord(session, record, refusal);
    } else {
      await this.#settleWithdrawal(session, init, state.policyVersion, record, refusal);
    }
  }

  async #settleWithdrawal(
    session: AccountSession,
    init: ConsentRequestInit,
    policyVersion: string,
    record: ConsentRecord | undefined,
    refusal: ConsentNotice | undefined,
  ): Promise<void> {
    const { account } = session;
    if (record?.decision === 'withdrawn') {
      this.#ledger.removeWithdrawal(account);
      this.#applyRecord(session, record, refusal);
      return;
    }
    const seen = this.#ledger.withdrawal(account)?.policyVersion ?? policyVersion;
    if (refusal !== undefined || seen !== policyVersion) {
      this.#apply('denied', refusal ?? 'policy_changed');
      return;
    }
    this.#ledger.addWithdrawal({ account, policyVersion });
    await this.#store(session, init, 'withdrawn', policyVersion);
  }

  async #grant(
    session: AccountSession,
    init: ConsentRequestInit,
    choice: number,
    seenPolicyVersion: string | null,
  ): Promise<void> {
    if (session.policyVersion === null) await this.#load(session, init);
    const askAgain = seenPolicyVersion === null && this.#snapshot.notice !== undefined;
    const policyVersion = seenPolicyVersion ?? session.policyVersion;
    if (policyVersion === null || askAgain) return;
    if (choice !== session.choices || !this.#isCurrent(session)) return;
    await this.#store(session, init, 'granted', policyVersion);
  }

  async #store(
    session: AccountSession,
    init: ConsentRequestInit,
    decision: ConsentRecord['decision'],
    policyVersion: string,
  ): Promise<void> {
    const choice = session.choices;
    try {
      const records = await storeConsent(
        this.#fetch,
        { purpose: this.#purpose, decision, policyVersion },
        init,
      );
      if (choice !== session.choices || !this.#isCurrent(session)) return;
      this.#ledger.removeWithdrawal(session.account);
      this.#applyRecord(session, this.#record(records));
    } catch (error) {
      const notice = refusalNotice(error);
      if (notice === undefined || !this.#isCurrent(session)) throw error;
      await this.#load(session, init, notice);
    }
  }

  #record(records: readonly ConsentRecord[]): ConsentRecord | undefined {
    return records.find((record) => record.purpose === this.#purpose);
  }

  #applyRecord(
    session: AccountSession,
    record: ConsentRecord | undefined,
    notice?: ConsentNotice,
  ): void {
    if (record === undefined) {
      this.#apply('unknown', notice);
    } else if (record.decision === 'withdrawn') {
      const byBrowser = record.source === 'global_privacy_control';
      this.#apply('denied', byBrowser ? 'global_privacy_control' : notice);
    } else if (record.policyVersion === session.policyVersion) {
      const starts = this.#analytics.consent !== 'granted';
      this.#apply('granted');
      if (starts) this.#analytics.identify(session.account);
    } else {
      this.#apply('unknown', 'policy_changed');
    }
  }

  #apply(consent: AnalyticsConsent, notice?: ConsentNotice, loading = false): void {
    if (this.#analytics.consent !== consent) this.#analytics.setConsent(consent);
    const before = this.#snapshot;
    if (before.consent === consent && before.notice === notice && before.loading === loading)
      return;
    this.#snapshot = { consent, notice, loading };
    for (const listener of this.#listeners) listener();
  }

  #isCurrent(session: AccountSession): boolean {
    return this.#session === session;
  }
}

function refusalNotice(error: unknown): ConsentNotice | undefined {
  if (hasErrorCode(error, 'consent_policy_version_stale')) return 'policy_changed';
  if (hasErrorCode(error, 'consent_global_privacy_control_conflict')) {
    return 'global_privacy_control';
  }
  return undefined;
}
