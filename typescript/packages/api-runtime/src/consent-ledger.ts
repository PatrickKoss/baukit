import { isRecord, isString, nullable, parseJson } from '@baukit/type-guards';

/** Synchronous storage such as `localStorage`. */
export interface AccountConsentStorage {
  getItem(key: string): string | null | undefined;
  setItem(key: string, value: string): void;
}

export interface UnsentWithdrawal {
  readonly account: string;
  /** The policy version the user saw, or `null` when none had loaded. */
  readonly policyVersion: string | null;
}

interface StoredConsent {
  /** The account the device's consent state belongs to. A visitor's choice has no owner. */
  readonly owner: string | null;
  readonly withdrawals: readonly UnsentWithdrawal[];
}

const EMPTY: StoredConsent = { owner: null, withdrawals: [] };

/** Remembers across restarts whose consent the device holds and which withdrawals the API lacks. */
export class ConsentLedger {
  readonly #storage: AccountConsentStorage;
  readonly #key: string;
  #unstored: StoredConsent | undefined;

  public constructor(storage: AccountConsentStorage, key: string) {
    this.#storage = storage;
    this.#key = key;
  }

  public get owner(): string | null {
    return this.#read().owner;
  }

  public setOwner(owner: string | null): void {
    this.#write({ ...this.#read(), owner });
  }

  public withdrawal(account: string): UnsentWithdrawal | undefined {
    return this.#read().withdrawals.find((entry) => entry.account === account);
  }

  public addWithdrawal(withdrawal: UnsentWithdrawal): void {
    this.removeWithdrawal(withdrawal.account);
    const stored = this.#read();
    this.#write({ ...stored, withdrawals: [...stored.withdrawals, withdrawal] });
  }

  /** Assigns the withdrawal of `from`, if any, to `to`. */
  public moveWithdrawal(from: string, to: string): void {
    const withdrawal = this.withdrawal(from);
    if (withdrawal === undefined) return;
    this.removeWithdrawal(from);
    this.addWithdrawal({ ...withdrawal, account: to });
  }

  public removeWithdrawal(account: string): void {
    const stored = this.#read();
    this.#write({
      ...stored,
      withdrawals: stored.withdrawals.filter((entry) => entry.account !== account),
    });
  }

  #read(): StoredConsent {
    if (this.#unstored !== undefined) return this.#unstored;
    try {
      return parseJson(this.#storage.getItem(this.#key) ?? null, isStoredConsent) ?? EMPTY;
    } catch {
      return EMPTY;
    }
  }

  #write(next: StoredConsent): void {
    try {
      this.#storage.setItem(this.#key, JSON.stringify(next));
      this.#unstored = undefined;
    } catch {
      this.#unstored = next;
    }
  }
}

const isNullableString = nullable(isString);

function isStoredConsent(value: unknown): value is StoredConsent {
  return (
    isRecord(value) &&
    isNullableString(value['owner']) &&
    Array.isArray(value['withdrawals']) &&
    value['withdrawals'].every(isUnsentWithdrawal)
  );
}

function isUnsentWithdrawal(value: unknown): value is UnsentWithdrawal {
  return (
    isRecord(value) &&
    typeof value['account'] === 'string' &&
    isNullableString(value['policyVersion'])
  );
}
