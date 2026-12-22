import { describe, expect, it, jest } from '@jest/globals';
import { InMemoryRecordStore } from '@baukit/data-contracts';

import {
  AppPreferenceRuntime,
  defaultAppPreferences,
  type AppPreferenceRecord,
  type AppPreferences,
} from './app-preferences';

describe('app preferences', () => {
  it('hydrates and updates a subject record through the generated record store', async () => {
    const records = new InMemoryRecordStore<AppPreferenceRecord>();
    await records.put({
      id: 'subject-a',
      language: 'de',
      mode: 'dark',
      primary: 'plum',
      secondary: 'green',
      analytics_consent: 'denied',
    });
    const visible: AppPreferences[] = [];
    const runtime = new AppPreferenceRuntime(records, (values) => visible.push(values));

    await expect(runtime.switchIdentity('subject-a')).resolves.toEqual({
      language: 'de',
      mode: 'dark',
      primary: 'plum',
      secondary: 'green',
      analyticsConsent: 'denied',
    });
    await expect(
      runtime.update({ language: 'system', analyticsConsent: 'granted' }),
    ).resolves.toEqual({
      language: 'system',
      mode: 'dark',
      primary: 'plum',
      secondary: 'green',
      analyticsConsent: 'granted',
    });
    await expect(records.get('subject-a')).resolves.toEqual({
      id: 'subject-a',
      language: 'system',
      mode: 'dark',
      primary: 'plum',
      secondary: 'green',
      analytics_consent: 'granted',
    });
    expect(visible.at(-1)?.analyticsConsent).toBe('granted');
  });

  it('publishes defaults before reading another identity and resets while signed out', async () => {
    const records = new InMemoryRecordStore<AppPreferenceRecord>();
    await records.put({
      id: 'subject-a',
      language: 'de',
      mode: 'dark',
      primary: 'plum',
      secondary: 'green',
      analytics_consent: 'granted',
    });
    await records.put({
      id: 'subject-b',
      language: 'system',
      mode: 'light',
      primary: 'plum',
      secondary: 'green',
      analytics_consent: 'denied',
    });
    const visible: AppPreferences[] = [];
    const runtime = new AppPreferenceRuntime(records, (values) => visible.push(values));
    await runtime.switchIdentity('subject-a');

    const switched = runtime.switchIdentity('subject-b');
    expect(visible.at(-1)).toEqual(defaultAppPreferences);
    await expect(switched).resolves.toEqual({
      language: 'system',
      mode: 'light',
      primary: 'plum',
      secondary: 'green',
      analyticsConsent: 'denied',
    });

    const reset = runtime.switchIdentity(null);
    expect(visible.at(-1)).toEqual(defaultAppPreferences);
    await expect(reset).resolves.toEqual(defaultAppPreferences);
  });

  it('publishes an optimistic appearance and rolls it back when persistence fails', async () => {
    let writesFail = false;
    const records = new InMemoryRecordStore<AppPreferenceRecord>(undefined, () => {
      if (writesFail) {
        throw new Error('appearance persistence failed');
      }
    });
    await records.put({
      id: 'subject-a',
      language: 'system',
      mode: 'system',
      primary: 'plum',
      secondary: 'green',
      analytics_consent: 'unknown',
    });
    const visible: AppPreferences[] = [];
    const runtime = new AppPreferenceRuntime(records, (values) => visible.push(values));
    await runtime.switchIdentity('subject-a');
    writesFail = true;

    const update = runtime.update({ mode: 'dark', primary: 'red' });
    expect(visible.at(-1)).toMatchObject({ mode: 'dark', primary: 'red' });
    await expect(update).rejects.toThrow('appearance persistence failed');
    expect(visible.at(-1)).toMatchObject({ mode: 'system', primary: 'plum' });
    expect(runtime.preferences).toMatchObject({ mode: 'system', primary: 'plum' });
  });

  it('stores both of two changes that are made at once', async () => {
    const records = new InMemoryRecordStore<AppPreferenceRecord>();
    const runtime = new AppPreferenceRuntime(records, jest.fn());
    await runtime.switchIdentity('subject-a');

    await Promise.all([runtime.update({ mode: 'dark' }), runtime.update({ language: 'de' })]);

    await expect(records.get('subject-a')).resolves.toMatchObject({ mode: 'dark', language: 'de' });
  });

  it('keeps the last used appearance while signed out and nothing else of the account', async () => {
    const records = new InMemoryRecordStore<AppPreferenceRecord>();
    const lastUsed = { mode: 'dark', primary: 'plum', secondary: 'green' } as const;
    const runtime = new AppPreferenceRuntime(records, jest.fn(), () => lastUsed);

    await expect(runtime.switchIdentity(null)).resolves.toEqual({
      ...lastUsed,
      language: 'system',
      analyticsConsent: 'unknown',
    });
  });
});
