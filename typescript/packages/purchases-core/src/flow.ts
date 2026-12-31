import { createCallQueue, ignoreFailure } from '@baukit/async';
import type {
  CreditBalanceSnapshot,
  EntitlementBackend,
  PlanReadOptions,
  VerifiedEntitlement,
} from './entitlement.js';
import { parseEntitlement } from './entitlement-parse.js';
import { isPurchaseError, PurchaseError } from './errors.js';
import type { PurchaseOfferings, PurchasePackage, PurchasesPort } from './port.js';

export const DEFAULT_REFRESH_ATTEMPTS = 5;
export const DEFAULT_REFRESH_INTERVAL_MS = 2_000;
export const DEFAULT_IDENTITY_TIMEOUT_MS = 30_000;
const NO_REVISION = -1;

/**
 * `loading` until the first read for this identity, `ready` after a verified answer,
 * `unavailable` when a read failed before any verified entitlement arrived. A failed
 * refresh keeps an earlier verified entitlement, like the backend's ticket cache.
 */
export type EntitlementStatus = 'signed_out' | 'loading' | 'ready' | 'unavailable';

export interface PurchaseState {
  readonly suiteSubject: string | null;
  readonly entitlementStatus: EntitlementStatus;
  readonly entitlement: VerifiedEntitlement | null;
  readonly creditBalance: CreditBalanceSnapshot | null;
}

export type PurchaseOutcome =
  | { readonly status: 'granted'; readonly entitlement: VerifiedEntitlement }
  | { readonly status: 'pending'; readonly entitlement: VerifiedEntitlement | null };

export type RestoreOutcome =
  | { readonly status: 'granted'; readonly entitlement: VerifiedEntitlement }
  | { readonly status: 'unchanged'; readonly entitlement: VerifiedEntitlement | null };

export type CreditPackOutcome =
  | { readonly status: 'credited'; readonly balance: CreditBalanceSnapshot }
  | { readonly status: 'pending'; readonly balance: CreditBalanceSnapshot | null };

export interface PurchaseFlowOptions {
  readonly port: PurchasesPort;
  readonly backend: EntitlementBackend;
  /** Backend reads after a purchase before the outcome is reported as pending. */
  readonly refreshAttempts?: number;
  readonly refreshIntervalMs?: number;
  readonly sleep?: (milliseconds: number) => Promise<void>;
  /** How long `identify` and `signOut` wait for the store, earlier calls included. Default 30 seconds. */
  readonly identityTimeoutMs?: number;
}

interface Identity {
  readonly generation: number;
  readonly suiteSubject: string;
  /** Counts the operations, so a read that started later has the higher number. */
  readonly startedAs: number;
}

interface Revisioned {
  readonly revision: number;
}

const SIGNED_OUT: PurchaseState = {
  suiteSubject: null,
  entitlementStatus: 'signed_out',
  entitlement: null,
  creditBalance: null,
};

function wait(milliseconds: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, milliseconds));
}

function storeError(error: unknown): PurchaseError {
  return isPurchaseError(error) ? error : new PurchaseError('store', { cause: error });
}

export class PurchaseFlow {
  readonly #port: PurchasesPort;
  readonly #backend: EntitlementBackend;
  readonly #attempts: number;
  readonly #interval: number;
  readonly #sleep: (milliseconds: number) => Promise<void>;
  readonly #identityTimeout: number;
  readonly #listeners = new Set<() => void>();
  readonly #inStoreOrder = createCallQueue();
  readonly #stopCustomerUpdates: () => void;
  #state: PurchaseState = SIGNED_OUT;
  #generation = 0;
  #started = 0;
  /** The operation that read the held value, or that found none. */
  readonly #readBy = { entitlement: 0, creditBalance: 0 };
  #busyGeneration: number | null = null;
  #disposed = false;

  constructor(options: PurchaseFlowOptions) {
    this.#port = options.port;
    this.#backend = options.backend;
    this.#attempts = Math.max(1, options.refreshAttempts ?? DEFAULT_REFRESH_ATTEMPTS);
    this.#interval = options.refreshIntervalMs ?? DEFAULT_REFRESH_INTERVAL_MS;
    this.#sleep = options.sleep ?? wait;
    this.#identityTimeout = options.identityTimeoutMs ?? DEFAULT_IDENTITY_TIMEOUT_MS;
    this.#stopCustomerUpdates = this.#port.onCustomerUpdate(() => {
      this.#refreshQuietly();
    });
  }

  readonly getState = (): PurchaseState => this.#state;

  readonly subscribe = (listener: () => void): (() => void) => {
    this.#listeners.add(listener);
    return () => {
      this.#listeners.delete(listener);
    };
  };

  /**
   * Purchases stay refused until the store has finished identifying this suite subject. Waits for
   * earlier store calls. Rejects with `identity_changed` when a newer `identify` or `signOut`
   * replaces it, and skips the store if it had not started yet. Rejects with `timeout` after
   * `identityTimeoutMs`. The flow still identifies this subject once the store answers.
   */
  async identify(suiteSubject: string): Promise<void> {
    if (suiteSubject.trim() === '') throw new PurchaseError('invalid_subject');
    const generation = this.#restart();
    const identifying = this.#identifyInStore(generation, suiteSubject);
    await this.#withinTimeout(identifying, () => {
      this.#refreshQuietly();
    });
  }

  /**
   * Clears the state at once. Resolves when the store has finished earlier calls and the reset.
   * Rejects with `timeout` after `identityTimeoutMs`. The reset still follows once the store answers.
   */
  async signOut(): Promise<void> {
    this.#restart();
    await this.#withinTimeout(this.#inStoreOrder(() => this.#port.reset()));
  }

  offerings(): Promise<PurchaseOfferings> {
    return this.#port.offerings();
  }

  /** Pass `passNetworkHold: true` when a person pressed a button for it. */
  async refreshEntitlement(options: PlanReadOptions = {}): Promise<VerifiedEntitlement | null> {
    const identity = this.#identity();
    let entitlement: VerifiedEntitlement | null;
    try {
      entitlement = await this.#backend.refreshEntitlement(options);
    } catch (error) {
      this.#assertGeneration(identity.generation);
      if (this.#state.entitlement === null) {
        this.#setState({ ...this.#state, entitlementStatus: 'unavailable' });
      }
      throw error;
    }
    this.#accept(identity, entitlement, 'entitlement');
    if (this.#state.entitlementStatus !== 'ready') {
      this.#setState({ ...this.#state, entitlementStatus: 'ready' });
    }
    return this.#state.entitlement;
  }

  /**
   * Accepts an entitlement the product already read from `GET /me/entitlement` for the
   * identified subject, so the flow skips its own first read. A lower revision than the one
   * held is ignored. Throws `TypeError` for a malformed body, `not_identified` before
   * `identify` resolves, and `subject_mismatch` for another subject. Does nothing after
   * `dispose`.
   */
  adoptEntitlement(entitlement: unknown): VerifiedEntitlement | null {
    if (this.#disposed) return this.#state.entitlement;
    const verified = parseEntitlement(entitlement);
    this.#accept(this.#identity(), verified, 'entitlement');
    if (this.#state.entitlementStatus !== 'ready') {
      this.#setState({ ...this.#state, entitlementStatus: 'ready' });
    }
    return this.#state.entitlement;
  }

  /** Pass `passNetworkHold: true` when a person pressed a button for it. */
  async refreshCreditBalance(options: PlanReadOptions = {}): Promise<CreditBalanceSnapshot | null> {
    const identity = this.#identity();
    const read = this.#backend.creditBalance?.bind(this.#backend);
    if (read === undefined) throw new PurchaseError('unavailable');
    const balance = await read(options);
    this.#accept(identity, balance, 'creditBalance');
    return this.#state.creditBalance;
  }

  purchase(item: PurchasePackage): Promise<PurchaseOutcome> {
    return this.#exclusive(async (identity) => {
      const baseline = await this.#entitlementBaseline();
      await this.#sell(identity, () => this.#port.purchase(item));
      const entitlement = await this.#poll(identity, baseline, () => this.refreshEntitlement());
      return entitlement
        ? { status: 'granted', entitlement }
        : { status: 'pending', entitlement: this.#state.entitlement };
    });
  }

  restore(): Promise<RestoreOutcome> {
    return this.#exclusive(async (identity) => {
      const baseline = await this.#entitlementBaseline();
      await this.#sell(identity, () => this.#port.restore());
      const entitlement = await this.#poll(identity, baseline, () => this.refreshEntitlement());
      return entitlement
        ? { status: 'granted', entitlement }
        : { status: 'unchanged', entitlement: this.#state.entitlement };
    });
  }

  purchaseCreditPack(item: PurchasePackage): Promise<CreditPackOutcome> {
    if (item.kind !== 'one_time') return Promise.reject(new PurchaseError('not_credit_pack'));
    return this.#exclusive(async (identity) => {
      const baseline = (await this.refreshCreditBalance())?.revision;
      await this.#sell(identity, () => this.#port.purchase(item));
      const balance = await this.#poll(identity, baseline ?? NO_REVISION, () =>
        this.refreshCreditBalance(),
      );
      return balance
        ? { status: 'credited', balance }
        : { status: 'pending', balance: this.#state.creditBalance };
    });
  }

  dispose(): void {
    this.#disposed = true;
    this.#stopCustomerUpdates();
    this.#listeners.clear();
  }

  async #identifyInStore(generation: number, suiteSubject: string): Promise<void> {
    await this.#storeCall(generation, () => this.#port.identify(suiteSubject));
    this.#setState({ ...SIGNED_OUT, suiteSubject, entitlementStatus: 'loading' });
  }

  /** Stops waiting after the limit. The work goes on, and `onLate` runs if it succeeds after all. */
  async #withinTimeout(work: Promise<void>, onLate?: () => void): Promise<void> {
    let timer: ReturnType<typeof setTimeout> | undefined;
    const limit = new Promise<never>((_resolve, reject) => {
      timer = setTimeout(() => {
        reject(new PurchaseError('timeout'));
        void ignoreFailure(work.then(onLate), 'the caller already has the timeout');
      }, this.#identityTimeout);
    });
    try {
      await Promise.race([work, limit]);
    } finally {
      clearTimeout(timer);
    }
  }

  async #entitlementBaseline(): Promise<number> {
    const entitlement = await this.refreshEntitlement();
    return entitlement?.revision ?? NO_REVISION;
  }

  async #sell(identity: Identity, call: () => Promise<void>): Promise<void> {
    try {
      await this.#storeCall(identity.generation, call);
    } catch (error) {
      throw storeError(error);
    }
  }

  async #storeCall(generation: number, call: () => Promise<void>): Promise<void> {
    await this.#inStoreOrder(() => {
      this.#assertGeneration(generation);
      return call();
    });
    this.#assertGeneration(generation);
  }

  async #poll<T extends Revisioned>(
    identity: Identity,
    baseline: number,
    read: () => Promise<T | null>,
  ): Promise<T | null> {
    for (let attempt = 0; attempt < this.#attempts; attempt += 1) {
      if (attempt > 0) await this.#sleep(this.#interval);
      this.#assertGeneration(identity.generation);
      const value = await this.#readTolerantly(read);
      if (value !== null && value.revision > baseline) return value;
    }
    return null;
  }

  async #readTolerantly<T>(read: () => Promise<T | null>): Promise<T | null> {
    try {
      return await read();
    } catch (error) {
      if (isPurchaseError(error)) throw error;
      return null;
    }
  }

  async #exclusive<T>(operation: (identity: Identity) => Promise<T>): Promise<T> {
    const identity = this.#identity();
    if (this.#busyGeneration === identity.generation) throw new PurchaseError('busy');
    this.#busyGeneration = identity.generation;
    try {
      return await operation(identity);
    } finally {
      if (this.#busyGeneration === identity.generation) this.#busyGeneration = null;
    }
  }

  #accept<K extends 'entitlement' | 'creditBalance'>(
    identity: Identity,
    value: PurchaseState[K],
    key: K,
  ): void {
    this.#assertGeneration(identity.generation);
    const isOlderRead = identity.startedAs < this.#readBy[key];
    if (value === null) {
      if (isOlderRead) return;
      this.#readBy[key] = identity.startedAs;
      if (this.#state[key] !== null) this.#setState({ ...this.#state, [key]: null });
      return;
    }
    if (value.suiteSubject !== identity.suiteSubject) throw new PurchaseError('subject_mismatch');
    const current = this.#state[key];
    if (current === null ? isOlderRead : value.revision < current.revision) return;
    this.#readBy[key] = Math.max(this.#readBy[key], identity.startedAs);
    this.#setState({ ...this.#state, [key]: value });
  }

  #identity(): Identity {
    const { suiteSubject } = this.#state;
    if (suiteSubject === null) throw new PurchaseError('not_identified');
    this.#started += 1;
    return { generation: this.#generation, suiteSubject, startedAs: this.#started };
  }

  #restart(): number {
    this.#generation += 1;
    this.#setState(SIGNED_OUT);
    return this.#generation;
  }

  #assertGeneration(generation: number): void {
    if (generation !== this.#generation) throw new PurchaseError('identity_changed');
  }

  #refreshQuietly(): void {
    if (this.#disposed || this.#state.suiteSubject === null) return;
    void ignoreFailure(this.refreshEntitlement(), 'the next refresh tries again');
  }

  #setState(state: PurchaseState): void {
    this.#state = state;
    for (const listener of this.#listeners) listener();
  }
}
