import { describe, expect, it } from 'vitest';

import {
  createAccountReminders,
  NO_ACCOUNT_REMINDERS,
  type AccountReminders,
  type AccountRemindersStorage,
} from './account-reminders.js';
import { InMemoryNotificationPlatform } from './memory.js';
import { ownedNotificationIdentifier } from './ownership.js';
import { createOwnedNotificationScheduler } from './scheduler.js';

const STORAGE_KEY = 'app.reminders.account';
const OWNER = { namespace: 'reminders' };
const FOREIGN = 'other-feature';
const TOMORROW = Date.parse('2030-01-02T09:00:00Z');

/** A phone with its storage. Both outlive an app that is started again. */
class Phone {
  readonly platform = new InMemoryNotificationPlatform<string>();
  readonly entries = new Map<string, string>();
  readonly shown = new Set<string>([FOREIGN]);
  readonly written: string[] = [];
  failingStorage: keyof AccountRemindersStorage | undefined;
  /** The app is killed before this step on the phone. */
  killedBefore = Number.POSITIVE_INFINITY;
  steps = 0;

  constructor() {
    this.platform.addUnrelated(FOREIGN);
  }

  planned(): string[] {
    return this.platform.pending().map(({ identifier }) => identifier);
  }

  startApp(): App {
    const scheduler = createOwnedNotificationScheduler(this.platform);
    const storage: AccountRemindersStorage = {
      get: async (key) => {
        await this.step('get');
        return this.entries.get(key) ?? null;
      },
      set: async (key, value) => {
        await this.step('set');
        this.written.push(value);
        this.entries.set(key, value);
      },
      delete: async (key) => {
        await this.step('delete');
        this.entries.delete(key);
      },
    };
    const reminders = createAccountReminders({
      storage,
      storageKey: STORAGE_KEY,
      removeFromPhone: async () => {
        await this.step();
        const { status } = await scheduler.replaceOwned(OWNER, []);
        await this.step();
        for (const identifier of this.shown) {
          if (identifier !== FOREIGN) this.shown.delete(identifier);
        }
        if (status !== 'complete') throw new Error('The phone kept reminders.');
      },
    });
    const schedule = async (logicalId: string): Promise<string> => {
      const { status } = await scheduler.replaceOwned(OWNER, [
        { logicalId, epochMilliseconds: TOMORROW, contentDigest: 'v1', content: 'private text' },
      ]);
      return status;
    };
    return { reminders, schedule };
  }

  private async step(call?: keyof AccountRemindersStorage): Promise<void> {
    this.steps += 1;
    if (this.steps > this.killedBefore) await new Promise<never>(() => undefined);
    if (call !== undefined && call === this.failingStorage) throw new Error(`${call} failed`);
  }
}

interface App {
  readonly reminders: AccountReminders;
  readonly schedule: (logicalId: string) => Promise<string>;
}

function gate(): { readonly passed: Promise<void>; readonly open: () => void } {
  let open = (): void => undefined;
  const passed = new Promise<void>((resolve) => {
    open = resolve;
  });
  return { passed, open };
}

const reminderOf = (account: string): string =>
  ownedNotificationIdentifier(OWNER.namespace, account);

/** Opens the account, plans one reminder and shows another one. */
async function openWithReminders(phone: Phone, account: string, app = phone.startApp()) {
  await app.reminders.openAccount(account);
  const planning = await app.reminders.startRefresh().plan(() => app.schedule(account));
  expect(planning).toEqual({ status: 'planned', value: 'complete' });
  phone.shown.add(`shown:${account}`);
  return app;
}

function expectNoReminders(phone: Phone): void {
  expect(phone.planned()).toEqual([FOREIGN]);
  expect([...phone.shown]).toEqual([FOREIGN]);
}

function expectRemindersOf(phone: Phone, account: string): void {
  expect(phone.planned()).toEqual([reminderOf(account), FOREIGN].sort());
  expect([...phone.shown]).toEqual([FOREIGN, `shown:${account}`]);
}

describe('reminders leave the phone with their account', () => {
  it('on a sign-out, planned and shown', async () => {
    const phone = new Phone();
    const { reminders } = await openWithReminders(phone, 'first');
    await reminders.removeAll();
    expectNoReminders(phone);
    expect(phone.entries.size).toBe(0);
  });

  it('on a sign-out before the account opened in this run of the app', async () => {
    const phone = new Phone();
    await openWithReminders(phone, 'first');
    await phone.startApp().reminders.removeAll();
    expectNoReminders(phone);
  });

  it('on a direct switch to another account', async () => {
    const phone = new Phone();
    const { reminders } = await openWithReminders(phone, 'first');
    await reminders.openAccount('second');
    expectNoReminders(phone);
  });

  it('on an erasure of the open account', async () => {
    const phone = new Phone();
    const { reminders } = await openWithReminders(phone, 'first');
    await reminders.eraseAccount('first');
    expectNoReminders(phone);
    expect(reminders.startRefresh().isOpen()).toBe(false);
  });

  it('on an erasure by the server after the session ended and the app started again', async () => {
    const phone = new Phone();
    const { reminders } = await openWithReminders(phone, 'first');
    reminders.closeAccount();
    await phone.startApp().reminders.eraseAccount('first');
    expectNoReminders(phone);
  });
});

describe('reminders stay', () => {
  it('when the session ends by itself, until another account opens', async () => {
    const phone = new Phone();
    const { reminders } = await openWithReminders(phone, 'first');
    reminders.closeAccount();
    await reminders.removeLeftovers();
    expectRemindersOf(phone, 'first');

    const next = phone.startApp();
    await next.reminders.removeLeftovers();
    await next.reminders.openAccount('first');
    expectRemindersOf(phone, 'first');

    next.reminders.closeAccount();
    await next.reminders.openAccount('second');
    expectNoReminders(phone);
  });

  it('when another account is erased', async () => {
    const phone = new Phone();
    const { reminders } = await openWithReminders(phone, 'second');
    await reminders.eraseAccount('first');
    expectRemindersOf(phone, 'second');
    expect(reminders.startRefresh().isOpen()).toBe(true);
  });
});

describe('a failed removal', () => {
  it('rejects, and runs again before the next account plans', async () => {
    const phone = new Phone();
    const { reminders, schedule } = await openWithReminders(phone, 'first');
    phone.platform.faults.failCancel(reminderOf('first'));
    await expect(reminders.removeAll()).rejects.toMatchObject({
      code: 'removal_failed',
      cause: new Error('The phone kept reminders.'),
    });
    expect(phone.planned()).toContain(reminderOf('first'));

    phone.platform.faults.failCancel(reminderOf('first'));
    await expect(reminders.openAccount('second')).rejects.toMatchObject({ code: 'removal_failed' });

    const refresh = reminders.startRefresh();
    let started = false;
    const plan = () => {
      started = true;
      expect(phone.planned()).toEqual([FOREIGN]);
      return schedule('second');
    };
    phone.platform.faults.failNextList();
    await expect(refresh.plan(plan)).rejects.toMatchObject({ code: 'removal_failed' });
    expect(started).toBe(false);

    expect(await refresh.plan(plan)).toEqual({ status: 'planned', value: 'complete' });
    expect(phone.planned()).toEqual([reminderOf('second'), FOREIGN].sort());
  });

  it('runs again when the same account returns, also if the storage failed too', async () => {
    const phone = new Phone();
    const { reminders } = await openWithReminders(phone, 'first');
    phone.failingStorage = 'delete';
    phone.platform.faults.failNextList();
    await expect(reminders.removeAll()).rejects.toMatchObject({
      code: 'removal_failed',
      causes: [new Error('The phone kept reminders.'), new Error('delete failed')],
    });
    phone.failingStorage = undefined;
    await reminders.openAccount('first');
    expectNoReminders(phone);
  });

  it.each(['get', 'set', 'delete'] as const)(
    'of the storage entry (%s) plans nothing until it works',
    async (call) => {
      const phone = new Phone();
      await openWithReminders(phone, 'first');
      const { reminders, schedule } = phone.startApp();
      phone.failingStorage = call;
      const failure = { code: 'storage_failed', cause: new Error(`${call} failed`) };
      await expect(reminders.openAccount('second')).rejects.toMatchObject(failure);
      const refresh = reminders.startRefresh();
      await expect(refresh.plan(() => schedule('second'))).rejects.toMatchObject(failure);
      phone.failingStorage = undefined;
      await refresh.plan(() => schedule('second'));
      expect(phone.planned()).toEqual([reminderOf('second'), FOREIGN].sort());
    },
  );
});

describe('a refresh that runs while the account changes', () => {
  const changes: [string, (reminders: AccountReminders) => Promise<void>][] = [
    ['signs out', (reminders) => reminders.removeAll()],
    ['is erased', (reminders) => reminders.eraseAccount('first')],
    ['is followed by another one', (reminders) => reminders.openAccount('second')],
    [
      'signs out and in again',
      async (reminders) => {
        await reminders.removeAll();
        await reminders.openAccount('first');
      },
    ],
  ];

  it.each(changes)('plans nothing once the account %s', async (_change, leave) => {
    const phone = new Phone();
    const { reminders, schedule } = await openWithReminders(phone, 'first');
    const refresh = reminders.startRefresh();
    const left = leave(reminders);
    const planning = refresh.plan(() => schedule('late'));
    await left;
    expect(await planning).toEqual({ status: 'account_left' });
    expect(refresh.isOpen()).toBe(false);
    expectNoReminders(phone);
  });

  it.each(changes)(
    'loses a reminder that the phone accepts after the account %s',
    async (_change, leave) => {
      const phone = new Phone();
      const { reminders, schedule } = await openWithReminders(phone, 'first');
      const reached = gate();
      const accepts = gate();
      const planning = reminders.startRefresh().plan(async () => {
        reached.open();
        await accepts.passed;
        return schedule('late');
      });
      await reached.passed;
      const left = leave(reminders);
      await new Promise((resolve) => setImmediate(resolve));
      accepts.open();
      await left;
      expect(await planning).toEqual({ status: 'account_left' });
      expectNoReminders(phone);
    },
  );

  it('does not take the reminders of the next account with it', async () => {
    const phone = new Phone();
    const { reminders, schedule } = await openWithReminders(phone, 'first');
    const reached = gate();
    const accepts = gate();
    const late = reminders.startRefresh().plan(async () => {
      reached.open();
      await accepts.passed;
      return schedule('late');
    });
    await reached.passed;
    const opened = reminders.openAccount('second');
    const next = reminders.startRefresh().plan(() => schedule('second'));
    accepts.open();
    await Promise.all([late, opened, next]);
    expect(phone.planned()).toEqual([reminderOf('second'), FOREIGN].sort());
  });

  it('rejects with the error of the plan and lets the next call run', async () => {
    const phone = new Phone();
    const { reminders } = await openWithReminders(phone, 'first');
    const failure = new Error('channel refused');
    await expect(reminders.startRefresh().plan(() => Promise.reject(failure))).rejects.toBe(
      failure,
    );
    await reminders.removeAll();
    expectNoReminders(phone);
  });
});

describe('an app killed before any step', () => {
  const removals: [string, (reminders: AccountReminders) => Promise<void>][] = [
    ['a sign-out', (reminders) => reminders.removeAll()],
    ['an erasure', (reminders) => reminders.eraseAccount('first')],
    ['a switch', (reminders) => reminders.openAccount('second')],
  ];

  async function countSteps(remove: (reminders: AccountReminders) => Promise<void>) {
    const phone = new Phone();
    const { reminders } = await openWithReminders(phone, 'first');
    phone.steps = 0;
    await remove(reminders);
    return phone.steps;
  }

  /** Kills the app before each step of the removal, from `firstStep` on, and starts it again. */
  async function killAtEachStep(
    remove: (reminders: AccountReminders) => Promise<void>,
    firstStep: number,
    startAgain: (reminders: AccountReminders, phone: Phone) => Promise<void>,
  ): Promise<void> {
    const count = await countSteps(remove);
    expect(count).toBeGreaterThan(2);
    for (let killedBefore = firstStep; killedBefore < count; killedBefore += 1) {
      const phone = new Phone();
      const { reminders } = await openWithReminders(phone, 'first');
      phone.steps = 0;
      phone.killedBefore = killedBefore;
      void remove(reminders);
      await new Promise((resolve) => setImmediate(resolve));
      phone.killedBefore = Number.POSITIVE_INFINITY;
      await startAgain(phone.startApp().reminders, phone);
    }
  }

  it.each(removals)('of %s has no old reminder once the next account opened', async (_, remove) => {
    await killAtEachStep(remove, 0, async (reminders, phone) => {
      await reminders.removeLeftovers();
      await reminders.openAccount('second');
      expectNoReminders(phone);
      expect([...phone.entries]).toEqual([[STORAGE_KEY, 'second']]);
    });
  });

  it('of a sign-out that began finishes it at the next start, when nobody signs in', async () => {
    await killAtEachStep(
      (reminders) => reminders.removeAll(),
      1,
      async (reminders, phone) => {
        await reminders.removeLeftovers();
        expectNoReminders(phone);
      },
    );
  });

  it('of a sign-out that did not begin keeps the reminders for a repeated sign-out', async () => {
    const phone = new Phone();
    await openWithReminders(phone, 'first');
    const { reminders } = phone.startApp();
    await reminders.removeLeftovers();
    expectRemindersOf(phone, 'first');
    await reminders.removeAll();
    expectNoReminders(phone);
  });

  it('of a late plan removes the reminder at the next start', async () => {
    const phone = new Phone();
    const { reminders, schedule } = await openWithReminders(phone, 'first');
    const reached = gate();
    void reminders.startRefresh().plan(() => {
      reached.open();
      return new Promise<never>(() => undefined);
    });
    await reached.passed;
    void reminders.removeAll();
    await new Promise((resolve) => setImmediate(resolve));
    await schedule('late');
    await phone.startApp().reminders.removeLeftovers();
    expectNoReminders(phone);
  });
});

it('stores the account ID and nothing else', async () => {
  const phone = new Phone();
  const { reminders } = await openWithReminders(phone, 'first');
  await reminders.openAccount('second');
  await reminders.removeAll();
  expect(phone.written).toEqual(['first', 'second']);
});

it('never plans in a build without notifications', async () => {
  await NO_ACCOUNT_REMINDERS.openAccount('first');
  const refresh = NO_ACCOUNT_REMINDERS.startRefresh();
  expect(await refresh.plan(() => Promise.reject(new Error('planned')))).toEqual({
    status: 'account_left',
  });
});
