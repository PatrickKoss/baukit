import { describe, expect, it, vi } from 'vitest';

import { InMemoryScopedPersistenceRegistryStore } from './index.js';
import { account, DAY, device, deviceWithTwoAccounts } from './test-support/accounts-on-device.js';

describe('an account that is erased while its partition is still selected', () => {
  const erased = { profileId: 'profile-a', account: account('a', DAY) };

  it('loses its partition when the next account opens', async () => {
    const { start, left } = await deviceWithTwoAccounts();
    const app = start();
    await app.selectSubject('profile-a', account('a', DAY));

    await app.handleAccountErased(erased);
    expect(await left()).toEqual(['profile-a', 'profile-b']);
    await app.selectSubject('profile-b', account('b', DAY));

    expect(await left()).toEqual(['profile-b']);
    expect(app.current()?.subject).toBe('profile-b');
  });

  it('keeps it when a newer token confirmed the profile', async () => {
    const { start, left } = await deviceWithTwoAccounts();
    const app = start();
    await app.selectSubject('profile-a', account('a', DAY + 1));

    await app.handleAccountErased(erased);
    await app.clear();

    expect(await left()).toEqual(['profile-a', 'profile-b']);
  });

  it('keeps a new profile that the same token confirmed', async () => {
    const { start, left } = device();
    const app = start();
    await app.selectSubject('profile-new', account('a', DAY));

    await app.handleAccountErased({ account: account('a', DAY) });
    await app.handleAccountErased(erased);
    await app.clear();

    expect(await left()).toEqual(['profile-new']);
  });
});

describe('a remembered erasure of an account', () => {
  const erased = { profileId: 'profile-a', account: account('a', DAY) };

  /** Calls `effect` once, right after the next registry update ran and before its caller hears of it. */
  function afterNextUpdate(registry: InMemoryScopedPersistenceRegistryStore, effect: () => void) {
    let isArmed = true;
    return Object.assign(registry, {
      withLock: async <TResult>(update: () => Promise<TResult>): Promise<TResult> => {
        const result = await update();
        if (isArmed) {
          isArmed = false;
          effect();
        }
        return result;
      },
    });
  }

  it('survives when the next account is selected while the registry update returns', async () => {
    const { registry, start, left } = await deviceWithTwoAccounts();
    const app = start();
    await app.clear();
    let next: Promise<unknown> = Promise.resolve();
    afterNextUpdate(registry, () => {
      next = app.selectSubject('profile-b', account('b', DAY));
    });

    const erasure = app.handleAccountErased(erased);
    const first = app.selectSubject('profile-a', account('a', DAY));
    await Promise.all([erasure, first]);
    await next;

    expect(await left()).toEqual(['profile-b']);
    expect(app.current()?.subject).toBe('profile-b');
  });

  it('is done when its account is selected while the registry update returns', async () => {
    const { registry, start, left } = await deviceWithTwoAccounts();
    const app = start();
    await app.clear();
    let next: Promise<unknown> = Promise.resolve();
    afterNextUpdate(registry, () => {
      next = app.selectSubject('profile-a', account('a', DAY));
    });

    await app.handleAccountErased(erased);
    await next;

    expect(app.current()).toBeUndefined();
    expect(await left()).toEqual(['profile-b']);
  });

  it('waits for an account that opens its first partition on this device', async () => {
    const { start, left } = device();
    const app = start();

    const erasure = app.handleAccountErased(erased);
    await app.selectSubject('profile-a', account('a', DAY));
    await erasure;
    expect(await left()).toEqual(['profile-a']);
    await app.clear();

    expect(await left()).toEqual([]);
  });

  it('is not replaced by a report that an older token made', async () => {
    const { start, left } = device();
    const app = start();
    await app.selectSubject('profile-a', account('a', DAY));

    await app.handleAccountErased(erased);
    await app.handleAccountErased({ ...erased, account: account('a', DAY - 1) });
    await app.clear();

    expect(await left()).toEqual([]);
  });

  it.each([1, 2])('is tried again alone when write %i of two fails', async (failing) => {
    const { registry, start, left } = await deviceWithTwoAccounts();
    const app = start();
    await app.selectSubject('profile-c', account('c', DAY));
    const store = registry.write.bind(registry);
    const write = vi.spyOn(registry, 'write').mockRejectedValue(new Error('full'));
    const reports = ['a', 'b'].map((name) =>
      app.handleAccountErased({ profileId: `profile-${name}`, account: account(name, DAY) }),
    );
    await Promise.allSettled(reports);
    let writes = 0;
    write.mockImplementation((document) => {
      const isMark = document.includes('"erasing":true');
      if (isMark) writes += 1;
      return isMark && writes === failing ? Promise.reject(new Error('full')) : store(document);
    });

    await app.selectSubject('profile-d', account('d', DAY));
    const afterOneFailure = await left();
    expect(afterOneFailure).toHaveLength(3);
    expect(afterOneFailure).toEqual(expect.arrayContaining(['profile-c', 'profile-d']));
    await app.selectSubject('profile-c', account('c', DAY));

    expect(await left()).toEqual(['profile-c', 'profile-d']);
  });
});
