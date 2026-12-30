import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { InMemoryScopedPersistenceRegistryStore, ScopedPersistenceLifecycle } from './index.js';

const MINUTE = 60_000;
const DAY = 86_400_000;
const START = 1_700_000_000_000;
const UNUSED = { unusedForMs: 30 * DAY };

/** A device whose clock runs on its own, because timers stop while it sleeps. */
function device() {
  const clock = { now: START };
  const registry = new InMemoryScopedPersistenceRegistryStore();
  const erased: string[] = [];
  const openTab = () =>
    new ScopedPersistenceLifecycle({
      namespace: 'app',
      registry,
      digest: (value) => Promise.resolve(value.endsWith('a') ? 'a'.repeat(64) : 'b'.repeat(64)),
      now: () => clock.now,
      open: () => Promise.resolve({ close: () => Promise.resolve() }),
      countUnsentChanges: () => Promise.resolve(0),
      erase: ({ subject }) => {
        erased.push(subject);
        return Promise.resolve();
      },
      resetUserScopedState: () => undefined,
    });
  return { clock, erased, openTab, registry };
}

beforeEach(() => {
  vi.useFakeTimers();
});

afterEach(() => {
  vi.useRealTimers();
});

describe('an account that stays open', () => {
  it('keeps its data when another tab purges after 40 days without a reload', async () => {
    const { clock, erased, openTab } = device();
    await openTab().selectSubject('account-a');
    for (let day = 0; day < 40; day += 1) {
      clock.now += DAY;
      await vi.advanceTimersByTimeAsync(MINUTE);
    }

    const result = await openTab().purgeSignedOutPartitions(UNUSED);

    expect(erased).toEqual([]);
    expect(result.kept).toMatchObject([{ subject: 'account-a', reason: 'recent' }]);
  });

  it('counts as used within a minute after the device slept for 40 days', async () => {
    const { clock, erased, openTab } = device();
    await openTab().selectSubject('account-a');
    clock.now += 40 * DAY;
    await vi.advanceTimersByTimeAsync(MINUTE);

    await openTab().purgeSignedOutPartitions(UNUSED);

    expect(erased).toEqual([]);
  });

  it('is purged once it was closed for long enough', async () => {
    const { clock, erased, openTab } = device();
    const tab = openTab();
    await tab.selectSubject('account-a');
    await tab.clear();
    clock.now += 40 * DAY;
    await vi.advanceTimersByTimeAsync(MINUTE);

    await openTab().purgeSignedOutPartitions(UNUSED);

    expect(erased).toEqual(['account-a']);
    expect(vi.getTimerCount()).toBe(0);
  });

  it('writes its use once a day', async () => {
    const { clock, openTab, registry } = device();
    await openTab().selectSubject('account-a');
    const write = vi.spyOn(registry, 'write');
    for (let minute = 0; minute < 60; minute += 1) {
      clock.now += DAY / 40;
      await vi.advanceTimersByTimeAsync(MINUTE);
    }

    expect(write).toHaveBeenCalledOnce();
  });

  it('writes the time again after the clock was set back', async () => {
    const { clock, openTab } = device();
    await openTab().selectSubject('account-a');
    clock.now -= 5 * DAY;
    await vi.advanceTimersByTimeAsync(MINUTE);

    const [account] = await openTab().listSignedOutPartitions();
    expect(account?.lastUsedAt).toBe(START - 5 * DAY);
  });
});
