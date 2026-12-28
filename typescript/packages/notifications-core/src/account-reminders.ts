export type AccountRemindersErrorCode = 'removal_failed' | 'storage_failed';

/** `causes` holds every error of the failed step, the first one also in `cause`. */
export class AccountRemindersError extends Error {
  override readonly name = 'AccountRemindersError';

  constructor(
    readonly code: AccountRemindersErrorCode,
    readonly causes: readonly unknown[],
  ) {
    super(code, { cause: causes[0] });
  }
}

/** Small records that outlive a sign-out and the end of the app, one per key. */
export interface AccountRemindersStorage {
  get(key: string): Promise<string | null>;
  set(key: string, value: string): Promise<void>;
  delete(key: string): Promise<void>;
}

export interface AccountRemindersOptions {
  readonly storage: AccountRemindersStorage;
  /** The entry under this key holds the ID of the account whose reminders are on the phone. */
  readonly storageKey: string;
  /**
   * Cancels every planned reminder of the app and dismisses the shown ones. Rejects when one is left.
   * It runs again after a failure, also when nothing is left to remove.
   */
  readonly removeFromPhone: () => Promise<void>;
}

export type ReminderPlanning<T> =
  { readonly status: 'planned'; readonly value: T } | { readonly status: 'account_left' };

/** One refresh of the reminders, for the account that was open when it started. */
export interface ReminderRefresh {
  /** False once the account left, also when it opened again since. */
  isOpen(): boolean;
  /**
   * Runs `plan` once the reminders of earlier accounts are gone, and not at all when the account left.
   * Rejects with `AccountRemindersError` when they can't be removed, and with the error of `plan`.
   *
   * Load the data before this call. A sign-out waits for `plan`, so it must only talk to the phone and
   * must not call `AccountReminders`.
   */
  plan<T>(plan: () => Promise<T>): Promise<ReminderPlanning<T>>;
}

/**
 * Keeps the local reminders of one account from the next one. Create it once per app. The calls run one
 * at a time in the order they were made. A call that rejects can be repeated.
 */
export interface AccountReminders {
  /**
   * Finishes a removal that an earlier run of the app did not. Call it at each start, also when nobody
   * is signed in.
   */
  removeLeftovers(): Promise<void>;
  /**
   * Lets `accountId` plan reminders. Removes those of another account, and those that nobody owns. After
   * a failure the next `plan` tries again.
   */
  openAccount(accountId: string): Promise<void>;
  /** Stops planning for the open account. Its reminders stay until another account opens. */
  closeAccount(): void;
  /**
   * Removes all reminders. Call it for a sign-out, before the session is deleted. If the account stays
   * signed in after all, call `openAccount` and refresh.
   */
  removeAll(): Promise<void>;
  /** Removes the reminders of an account whose data is erased, and keeps those of another one. */
  eraseAccount(accountId: string): Promise<void>;
  /** Call it before the refresh reads the data of the account. */
  startRefresh(): ReminderRefresh;
}

interface OpenAccount {
  readonly id: string;
  /** True once the phone holds no reminder of anyone else. */
  isReady: boolean;
}

async function settle(call: () => Promise<unknown>): Promise<unknown[]> {
  try {
    await call();
    return [];
  } catch (error) {
    return [error];
  }
}

async function onStorage<T>(call: () => Promise<T>): Promise<T> {
  try {
    return await call();
  } catch (error) {
    throw new AccountRemindersError('storage_failed', [error]);
  }
}

/** The reminders on the phone together with the entry that names their owner. */
class PhoneReminders {
  private readonly running = new Set<Promise<unknown>>();
  private isRemovalUnfinished = false;

  constructor(private readonly options: AccountRemindersOptions) {}

  /** Null when the reminders must go, because nobody owns them or their removal failed. */
  async owner(): Promise<string | null> {
    const { storage, storageKey } = this.options;
    return this.isRemovalUnfinished ? null : onStorage(() => storage.get(storageKey));
  }

  async setOwner(accountId: string): Promise<void> {
    const { storage, storageKey } = this.options;
    await onStorage(() => storage.set(storageKey, accountId));
  }

  /** The entry goes first: without one, the next start removes what this run could not. */
  async remove(): Promise<void> {
    const { storage, storageKey, removeFromPhone } = this.options;
    this.isRemovalUnfinished = true;
    const storageFailures = await settle(() => storage.delete(storageKey));
    await Promise.allSettled(this.running);
    const removalFailures = await settle(removeFromPhone);
    if (removalFailures.length > 0) {
      throw new AccountRemindersError('removal_failed', [...removalFailures, ...storageFailures]);
    }
    if (storageFailures.length > 0) {
      throw new AccountRemindersError('storage_failed', storageFailures);
    }
    this.isRemovalUnfinished = false;
  }

  async run<T>(plan: () => Promise<T>): Promise<T> {
    const planning = plan();
    this.running.add(planning);
    try {
      return await planning;
    } finally {
      this.running.delete(planning);
    }
  }
}

export function createAccountReminders(options: AccountRemindersOptions): AccountReminders {
  const phone = new PhoneReminders(options);
  let open: OpenAccount | undefined;
  let previous: Promise<unknown> = Promise.resolve();

  function enqueue(step: () => Promise<void>): Promise<void> {
    const result = previous.then(step);
    previous = Promise.allSettled([result]);
    return result;
  }

  async function prepare(account: OpenAccount): Promise<void> {
    if (account.isReady || account !== open) return;
    if ((await phone.owner()) !== account.id) {
      await phone.remove();
      await phone.setOwner(account.id);
    }
    account.isReady = true;
  }

  function startRefresh(): ReminderRefresh {
    const account = open;
    const isOpen = (): boolean => account !== undefined && account === open;
    return {
      isOpen,
      async plan(plan) {
        if (account === undefined) return { status: 'account_left' };
        await enqueue(() => prepare(account));
        if (!isOpen()) return { status: 'account_left' };
        const value = await phone.run(plan);
        return isOpen() ? { status: 'planned', value } : { status: 'account_left' };
      },
    };
  }

  return {
    removeLeftovers: () =>
      enqueue(async () => {
        if ((await phone.owner()) === null) await phone.remove();
      }),
    openAccount(accountId) {
      const account = open?.id === accountId ? open : { id: accountId, isReady: false };
      open = account;
      return enqueue(() => prepare(account));
    },
    closeAccount() {
      open = undefined;
    },
    removeAll() {
      open = undefined;
      return enqueue(() => phone.remove());
    },
    eraseAccount(accountId) {
      if (open?.id === accountId) open = undefined;
      return enqueue(async () => {
        const owner = await phone.owner();
        if (owner === null || owner === accountId) await phone.remove();
      });
    },
    startRefresh,
  };
}

/** For builds without local notifications, such as the web build. Stores nothing and never plans. */
export const NO_ACCOUNT_REMINDERS: AccountReminders = {
  removeLeftovers: () => Promise.resolve(),
  openAccount: () => Promise.resolve(),
  closeAccount: () => undefined,
  removeAll: () => Promise.resolve(),
  eraseAccount: () => Promise.resolve(),
  startRefresh: () => ({
    isOpen: () => false,
    plan: () => Promise.resolve({ status: 'account_left' }),
  }),
};
