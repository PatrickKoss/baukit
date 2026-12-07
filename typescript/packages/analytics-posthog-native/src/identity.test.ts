import { AnalyticsClient, analyticsIdentityKeys } from '@baukit/analytics-core';
import { expect, it, vi } from 'vitest';

import { createPostHogNativeTransport, PostHogNativeTransport } from './index.js';
import type { PostHogNativeClient } from './index.js';
import { HydratedAnalyticsStorage } from './storage.js';

interface AppOpened {
  name: 'app_opened';
  properties: object;
}

const ALICE = '10000000-0000-4000-8000-000000000001';
const opened: AppOpened = { name: 'app_opened', properties: {} };

/** Keeps its identity across starts like posthog-react-native 4.78, where bootstrap only fills gaps. */
class FakePhone {
  public readonly recordedAs: string[] = [];
  readonly #files = new Map<string, string>();
  #distinctId: string | undefined;
  #resets = 0;

  public async start(): Promise<AnalyticsClient<AppOpened>> {
    const storage = await HydratedAnalyticsStorage.load({
      persistence: {
        getItem: (key) => Promise.resolve(this.#files.get(key) ?? null),
        setItem: (key, value) => Promise.resolve(void this.#files.set(key, value)),
        removeItem: (key) => Promise.resolve(void this.#files.delete(key)),
      },
      persistentKeys: analyticsIdentityKeys('app'),
    });
    return new AnalyticsClient<AppOpened>({
      context: {
        schema_version: 1,
        app: 'example-native',
        app_version: '1.0.0',
        platform: 'native',
        environment: 'test',
        locale: 'en-GB',
      },
      allowlist: { app_opened: [] },
      storage,
      storageKeyPrefix: 'app',
      development: false,
      transport: createPostHogNativeTransport<AppOpened>({
        apiKey: 'phc_key',
        apiHost: 'https://posthog.example.test',
        initializer: (_key, { bootstrap }) => {
          this.#distinctId ??= bootstrap?.distinctId;
          return this.#posthog();
        },
      }),
    });
  }

  #posthog(): PostHogNativeClient {
    return {
      capture: () => this.recordedAs.push(this.#distinctId ?? ''),
      identify: (id) => (this.#distinctId = id),
      alias: vi.fn(),
      reset: () => (this.#distinctId = `fresh-${String(++this.#resets)}`),
      optIn: vi.fn(),
      optOut: vi.fn(),
      setPersistedProperty: vi.fn(),
    };
  }
}

it.each([false, true])(
  'records a visitor after sign-out as nobody else, restart %s',
  async (restart) => {
    const phone = new FakePhone();
    const alice = await phone.start();
    alice.setConsent('granted');
    alice.identify(ALICE);
    alice.capture(opened);
    await alice.flush();
    alice.setConsent('unknown');
    alice.reset();

    const visitor = restart ? await phone.start() : alice;
    visitor.setConsent('granted');
    visitor.capture(opened);
    await visitor.flush();

    expect(phone.recordedAs).toEqual([ALICE, 'fresh-1']);
  },
);

it('rejects a reset that PostHog failed to apply', async () => {
  const failure = new Error('storage is full');
  const onError = vi.fn();
  const reset = vi.fn().mockRejectedValueOnce(failure).mockResolvedValue(undefined);
  const client: PostHogNativeClient = {
    capture: vi.fn(),
    identify: vi.fn(),
    alias: vi.fn(),
    reset,
    optIn: vi.fn(),
    optOut: vi.fn(),
    setPersistedProperty: vi.fn(),
  };
  const transport = new PostHogNativeTransport(client, onError);
  const batch = [
    { type: 'reset', captured_at: '2026-08-08T10:00:00.000Z', previous_anonymous_id: ALICE },
  ] as const;

  await expect(transport.send(batch)).rejects.toThrow('identity reset');
  expect(onError).toHaveBeenCalledWith(failure);
  await expect(transport.send(batch)).resolves.toBeUndefined();
});
