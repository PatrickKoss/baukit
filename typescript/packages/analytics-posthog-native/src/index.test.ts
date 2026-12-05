import { AnalyticsClient } from '@baukit/analytics-core';
import type { AnalyticsContext, AnalyticsEnvelope, EventAllowlist } from '@baukit/analytics-core';
import { describe, expect, it, vi } from 'vitest';

import {
  createPostHogNativeTransport,
  PostHogNativeTransport,
  type PostHogNativeClient,
} from './index.js';

interface ProductEvent {
  name: 'onboarding_started';
  properties: { source: 'organic' | 'invite'; contact?: string };
}

const ANONYMOUS_ID = '00000000-0000-4000-8000-000000000001';
const USER_ID = '10000000-0000-4000-8000-000000000001';
const CAPTURED_AT = '2026-08-08T10:00:00.000Z';

const context: AnalyticsContext = {
  schema_version: 1,
  app: 'example-native',
  app_version: '1.0.0',
  platform: 'native',
  environment: 'test',
  locale: 'en-GB',
};

interface MockClient {
  readonly client: PostHogNativeClient;
  readonly capture: ReturnType<typeof vi.fn>;
  readonly identify: ReturnType<typeof vi.fn>;
  readonly alias: ReturnType<typeof vi.fn>;
  readonly reset: ReturnType<typeof vi.fn>;
  readonly optIn: ReturnType<typeof vi.fn>;
  readonly optOut: ReturnType<typeof vi.fn>;
  readonly setPersistedProperty: ReturnType<typeof vi.fn>;
  readonly queue: string[];
}

function createMockClient(): MockClient {
  const capture = vi.fn();
  const identify = vi.fn();
  const alias = vi.fn();
  const reset = vi.fn();
  const optIn = vi.fn();
  const optOut = vi.fn();
  const setPersistedProperty = vi.fn();
  const queue: string[] = [];
  let optedOut = true;
  const client: PostHogNativeClient = {
    capture(event, properties, options) {
      capture(event, properties, options);
      if (!optedOut) {
        queue.push(event);
      }
    },
    identify,
    alias,
    reset() {
      reset();
      optedOut = true;
    },
    optIn() {
      optIn();
      optedOut = false;
    },
    optOut() {
      optOut();
      optedOut = true;
    },
    setPersistedProperty(key, value) {
      setPersistedProperty(key, value);
      if (Array.isArray(value)) {
        queue.length = 0;
      }
    },
  };
  return {
    client,
    capture,
    identify,
    alias,
    reset,
    optIn,
    optOut,
    setPersistedProperty,
    queue,
  };
}

function lifecycleEnvelopes(): readonly AnalyticsEnvelope<ProductEvent>[] {
  return [
    {
      type: 'capture',
      captured_at: CAPTURED_AT,
      anonymous_id: ANONYMOUS_ID,
      event: {
        ...context,
        name: 'onboarding_started',
        properties: { source: 'organic', contact: '[redacted]' },
      },
    },
    {
      type: 'identify',
      captured_at: CAPTURED_AT,
      anonymous_id: ANONYMOUS_ID,
      user_id: USER_ID,
      traits: { plan: 'free', email: '[redacted]' },
    },
    {
      type: 'alias',
      captured_at: CAPTURED_AT,
      anonymous_id: ANONYMOUS_ID,
      user_id: USER_ID,
    },
    {
      type: 'reset',
      captured_at: CAPTURED_AT,
      previous_anonymous_id: ANONYMOUS_ID,
      previous_user_id: USER_ID,
    },
  ];
}

describe('PostHogNativeTransport mapping', () => {
  it('maps capture, identify, alias, and reset without adding properties', async () => {
    const posthog = createMockClient();
    const transport = new PostHogNativeTransport<ProductEvent>(posthog.client);

    await transport.send(lifecycleEnvelopes());

    expect(posthog.capture).toHaveBeenCalledWith(
      'onboarding_started',
      {
        source: 'organic',
        contact: '[redacted]',
        ...context,
      },
      { timestamp: new Date(CAPTURED_AT) },
    );
    expect(posthog.identify).toHaveBeenCalledWith(USER_ID, {
      plan: 'free',
      email: '[redacted]',
    });
    expect(posthog.alias).toHaveBeenCalledWith(USER_ID);
    expect(posthog.reset).toHaveBeenCalledWith();
  });

  it('restores SDK consent after reset, in the same batch and later batches', async () => {
    const posthog = createMockClient();
    const transport = new PostHogNativeTransport<ProductEvent>(posthog.client);
    const capture = lifecycleEnvelopes().slice(0, 1);
    const reset = lifecycleEnvelopes().slice(3);

    await transport.send([...capture, ...reset, ...capture]);
    await transport.send(capture);

    expect(posthog.optIn).toHaveBeenCalledTimes(2);
    expect(posthog.queue).toEqual(Array<string>(3).fill('onboarding_started'));
  });

  it('keeps consent withdrawn while an asynchronous reset finishes', async () => {
    const posthog = createMockClient();
    let finishReset: (() => void) | undefined;
    const reset = vi.fn<() => Promise<void>>(
      () =>
        new Promise<void>((resolve) => {
          finishReset = resolve;
        }),
    );
    const client = { ...posthog.client, reset };
    const transport = new PostHogNativeTransport<ProductEvent>(client);
    await transport.send(lifecycleEnvelopes().slice(0, 1));
    const sending = transport.send(lifecycleEnvelopes().slice(3));
    await vi.waitFor(() => {
      expect(finishReset).toBeDefined();
    });
    await transport.clearPending();
    finishReset?.();
    await sending;

    expect(posthog.optIn).toHaveBeenCalledOnce();
    expect(posthog.optOut).toHaveBeenCalledOnce();
    expect(posthog.queue).toEqual([]);
  });

  it('keeps consent withdrawn when SDK opt-in finishes after withdrawal', async () => {
    const posthog = createMockClient();
    let finishOptIn: (() => Promise<void>) | undefined;
    const optIn = vi.fn<() => Promise<void>>(
      () =>
        new Promise<void>((resolve) => {
          finishOptIn = async () => {
            await posthog.client.optIn();
            resolve();
          };
        }),
    );
    const transport = new PostHogNativeTransport<ProductEvent>({ ...posthog.client, optIn });
    const sending = transport.send(lifecycleEnvelopes().slice(0, 1));
    await vi.waitFor(() => {
      expect(finishOptIn).toBeDefined();
    });
    await transport.clearPending();
    await finishOptIn?.();
    await sending;

    expect(posthog.capture).not.toHaveBeenCalled();
    expect(posthog.optOut).toHaveBeenCalledTimes(2);
    await Promise.resolve(posthog.client.capture('consent_probe'));
    expect(posthog.queue).toEqual([]);
  });

  it('starts the client again after a failed start', async () => {
    const posthog = createMockClient();
    const start = vi
      .fn<() => Promise<PostHogNativeClient>>()
      .mockRejectedValueOnce(new Error('offline'))
      .mockResolvedValue(posthog.client);
    const transport = new PostHogNativeTransport<ProductEvent>(start);

    await expect(transport.send(lifecycleEnvelopes())).rejects.toThrow('identity reset');
    await transport.send(lifecycleEnvelopes());

    expect(start).toHaveBeenCalledTimes(2);
    expect(posthog.identify).toHaveBeenCalledOnce();
  });

  it('contains client and diagnostic failures', async () => {
    const posthog = createMockClient();
    posthog.capture.mockImplementation(() => {
      throw new Error('provider failed');
    });
    const transport = new PostHogNativeTransport<ProductEvent>(posthog.client, () => {
      throw new Error('diagnostic failed');
    });

    await expect(transport.send(lifecycleEnvelopes())).resolves.toBeUndefined();
    expect(posthog.identify).toHaveBeenCalledOnce();
  });
});

describe('createPostHogNativeTransport', () => {
  it('requires a self-hosted API host and API key', () => {
    expect(() => createPostHogNativeTransport({ apiKey: 'phc_key', apiHost: '' })).toThrow(
      'apiHost must not be empty',
    );
    expect(() =>
      createPostHogNativeTransport({ apiKey: 'phc_key', apiHost: 'posthog.internal' }),
    ).toThrow('apiHost must be an absolute http(s) URL');
    expect(() =>
      createPostHogNativeTransport({ apiKey: '', apiHost: 'https://posthog.example.test' }),
    ).toThrow('apiKey must not be empty');
  });

  it('initializes lazily with typed-only privacy defaults and the core anonymous ID', async () => {
    const posthog = createMockClient();
    const initializer = vi.fn(() => posthog.client);
    const transport = createPostHogNativeTransport<ProductEvent>({
      apiKey: ' phc_key ',
      apiHost: 'https://posthog.example.test/',
      initializer,
    });

    expect(initializer).not.toHaveBeenCalled();
    await transport.send(lifecycleEnvelopes().slice(0, 1));

    expect(initializer).toHaveBeenCalledWith(
      'phc_key',
      expect.objectContaining({
        host: 'https://posthog.example.test',
        bootstrap: { distinctId: ANONYMOUS_ID, isIdentifiedId: false },
        captureAppLifecycleEvents: false,
        capturePushNotificationOpened: false,
        capturePushNotificationSubscriptions: false,
        disableSurveys: true,
        enableSessionReplay: false,
        errorTracking: { autocapture: false },
        defaultOptIn: false,
        personProfiles: 'identified_only',
        preloadFeatureFlags: false,
        setDefaultPersonProperties: false,
      }),
    );
  });
});

describe('native adapter composed with analytics core', () => {
  it('opts out and clears the persisted provider queue when consent is withdrawn', async () => {
    const posthog = createMockClient();
    const transport = new PostHogNativeTransport<ProductEvent>(posthog.client);
    const clearPending = vi.spyOn(transport, 'clearPending');
    const analytics = new AnalyticsClient<ProductEvent>({
      context,
      allowlist: { onboarding_started: ['source'] },
      transport,
      uuidFactory: () => ANONYMOUS_ID,
      flushBatchSize: 100,
      flushIntervalMs: 60_000,
      development: false,
    });

    analytics.setConsent('granted');
    analytics.capture({ name: 'onboarding_started', properties: { source: 'organic' } });
    await analytics.flush();
    expect(posthog.queue).toEqual(['onboarding_started']);

    analytics.setConsent('denied');
    await vi.waitFor(() => {
      expect(posthog.queue).toEqual([]);
    });

    expect(clearPending).toHaveBeenCalledOnce();
    expect(posthog.optOut).toHaveBeenCalledOnce();
    expect(posthog.setPersistedProperty.mock.calls).toEqual([
      ['queue', []],
      ['ai_queue', []],
      ['ai_capture_queue', []],
      ['logs_queue', []],
    ]);
  });

  it('drops before consent and transports only allowlisted, scrubbed properties after opt-in', async () => {
    const posthog = createMockClient();
    const allowlist = {
      onboarding_started: ['source', 'contact'],
    } as const satisfies EventAllowlist<ProductEvent>;
    const analytics = new AnalyticsClient<ProductEvent>({
      context,
      allowlist,
      transport: new PostHogNativeTransport(posthog.client),
      uuidFactory: () => ANONYMOUS_ID,
      flushBatchSize: 100,
      flushIntervalMs: 60_000,
      development: false,
    });

    analytics.capture({ name: 'onboarding_started', properties: { source: 'organic' } });
    await analytics.flush();
    analytics.setConsent('denied');
    analytics.capture({ name: 'onboarding_started', properties: { source: 'invite' } });
    await analytics.flush();
    expect(posthog.capture).not.toHaveBeenCalled();

    analytics.setConsent('granted');
    const unlisted: ProductEvent & { properties: { unlisted: string } } = {
      name: 'onboarding_started',
      properties: {
        source: 'organic',
        contact: 'person@example.com',
        unlisted: 'must not arrive',
      },
    };
    analytics.capture(unlisted);
    await analytics.flush();

    expect(posthog.capture).toHaveBeenCalledOnce();
    expect(posthog.capture).toHaveBeenCalledWith(
      'onboarding_started',
      {
        source: 'organic',
        contact: '[redacted]',
        ...context,
      },
      expect.any(Object),
    );
  });
});
