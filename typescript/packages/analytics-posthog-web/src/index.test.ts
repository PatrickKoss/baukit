import { PostHog } from 'posthog-js';
import { AnalyticsClient, InMemoryAnalyticsStorage } from '@baukit/analytics-core';
import type { AnalyticsContext, AnalyticsEnvelope, EventAllowlist } from '@baukit/analytics-core';
import { describe, expect, it, vi } from 'vitest';

import { createPostHogWebTransport, PostHogWebTransport, type PostHogWebClient } from './index.js';

interface ProductEvent {
  name: 'onboarding_started';
  properties: { source: 'organic' | 'invite'; contact?: string };
}

const ANONYMOUS_ID = '00000000-0000-4000-8000-000000000001';
const USER_ID = '10000000-0000-4000-8000-000000000001';
const CAPTURED_AT = '2026-08-08T10:00:00.000Z';

const context: AnalyticsContext = {
  schema_version: 1,
  app: 'example-web',
  app_version: '1.0.0',
  platform: 'web',
  environment: 'test',
  locale: 'en-GB',
};

interface MockClient {
  readonly client: PostHogWebClient;
  readonly capture: ReturnType<typeof vi.fn>;
  readonly identify: ReturnType<typeof vi.fn>;
  readonly alias: ReturnType<typeof vi.fn>;
  readonly reset: ReturnType<typeof vi.fn>;
  readonly optIn: ReturnType<typeof vi.fn>;
  readonly optOut: ReturnType<typeof vi.fn>;
  readonly queue: string[];
}

function createMockClient(): MockClient {
  const capture = vi.fn();
  const identify = vi.fn();
  const alias = vi.fn();
  const reset = vi.fn();
  const optIn = vi.fn();
  const optOut = vi.fn();
  const queue: string[] = [];
  let optedOut = true;
  const client = {
    capture(event: string, properties?: Readonly<Record<string, unknown>>, options?: object) {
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
    opt_in_capturing(options?: { readonly captureEventName?: string | null | false }) {
      optIn(options);
      optedOut = false;
    },
    opt_out_capturing() {
      optOut();
      optedOut = true;
    },
    _requestQueue: { _queue: queue },
  } satisfies PostHogWebClient & { _requestQueue: { _queue: string[] } };
  return { client, capture, identify, alias, reset, optIn, optOut, queue };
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

describe('PostHogWebTransport mapping', () => {
  it('maps capture, identify, alias, and reset without adding properties', async () => {
    const posthog = createMockClient();
    const transport = new PostHogWebTransport<ProductEvent>(posthog.client);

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
    expect(posthog.alias).toHaveBeenCalledWith(USER_ID, ANONYMOUS_ID);
    expect(posthog.reset).toHaveBeenCalledWith();
  });

  it('restores SDK consent after reset, in the same batch and later batches', async () => {
    const posthog = createMockClient();
    const transport = new PostHogWebTransport<ProductEvent>(posthog.client);
    const capture = lifecycleEnvelopes().slice(0, 1);
    const reset = lifecycleEnvelopes().slice(3);

    await transport.send([...capture, ...reset, ...capture]);
    await transport.send(capture);

    expect(posthog.optIn).toHaveBeenCalledTimes(2);
    expect(posthog.queue).toEqual(Array<string>(3).fill('onboarding_started'));
  });

  it('preserves consent through reset with the installed PostHog SDK', async () => {
    const posthog = new PostHog();
    posthog.init('phc_test', {
      api_host: 'https://posthog.example.test',
      persistence: 'memory',
      opt_out_capturing_by_default: true,
      autocapture: false,
      capture_pageview: false,
      disable_session_recording: true,
      advanced_disable_flags: true,
    });
    const transport = new PostHogWebTransport<ProductEvent>(posthog);
    await transport.send(lifecycleEnvelopes().slice(0, 1));
    expect(posthog.has_opted_out_capturing()).toBe(false);

    await transport.send(lifecycleEnvelopes().slice(3));
    expect(posthog.has_opted_out_capturing()).toBe(false);

    await transport.clearPending();
    expect(posthog.has_opted_out_capturing()).toBe(true);
  });

  it('starts the client again after a failed start', async () => {
    const posthog = createMockClient();
    const start = vi
      .fn<() => Promise<PostHogWebClient>>()
      .mockRejectedValueOnce(new Error('offline'))
      .mockResolvedValue(posthog.client);
    const transport = new PostHogWebTransport<ProductEvent>(start);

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
    const transport = new PostHogWebTransport<ProductEvent>(posthog.client, () => {
      throw new Error('diagnostic failed');
    });

    await expect(transport.send(lifecycleEnvelopes())).resolves.toBeUndefined();
    expect(posthog.identify).toHaveBeenCalledOnce();
  });
});

describe('createPostHogWebTransport', () => {
  it('requires a self-hosted API host and API key', () => {
    expect(() => createPostHogWebTransport({ apiKey: 'phc_key', apiHost: '' })).toThrow(
      'apiHost must not be empty',
    );
    expect(() =>
      createPostHogWebTransport({ apiKey: 'phc_key', apiHost: 'posthog.internal' }),
    ).toThrow('apiHost must be an absolute http(s) URL');
    expect(() =>
      createPostHogWebTransport({ apiKey: '', apiHost: 'https://posthog.example.test' }),
    ).toThrow('apiKey must not be empty');
  });

  it('initializes lazily with typed-only privacy defaults and the core anonymous ID', async () => {
    const posthog = createMockClient();
    const initializer = vi.fn(() => posthog.client);
    const transport = createPostHogWebTransport<ProductEvent>({
      apiKey: ' phc_key ',
      apiHost: 'https://posthog.example.test/',
      initializer,
    });

    expect(initializer).not.toHaveBeenCalled();
    await transport.send(lifecycleEnvelopes().slice(0, 1));

    expect(initializer).toHaveBeenCalledWith(
      'phc_key',
      expect.objectContaining({
        api_host: 'https://posthog.example.test',
        autocapture: false,
        capture_pageview: false,
        capture_pageleave: false,
        capture_exceptions: false,
        disable_session_recording: true,
        disable_surveys: true,
        advanced_disable_feature_flags_on_first_load: true,
        opt_out_capturing_by_default: true,
        opt_out_persistence_by_default: true,
        person_profiles: 'identified_only',
        save_campaign_params: false,
        save_referrer: false,
        bootstrap: { distinctID: ANONYMOUS_ID, isIdentifiedID: false },
      }),
    );
  });
});

describe('web adapter composed with analytics core', () => {
  it('opts out and clears the provider request queue when consent is withdrawn', async () => {
    const posthog = createMockClient();
    const transport = new PostHogWebTransport<ProductEvent>(posthog.client);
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
  });

  it('drops before consent and transports only allowlisted, scrubbed properties after opt-in', async () => {
    const posthog = createMockClient();
    const allowlist = {
      onboarding_started: ['source', 'contact'],
    } as const satisfies EventAllowlist<ProductEvent>;
    const analytics = new AnalyticsClient<ProductEvent>({
      context,
      allowlist,
      transport: new PostHogWebTransport(posthog.client),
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

describe('identity after sign-out', () => {
  /** Bootstraps like posthog-js 1.435: an anonymous ID replaces the stored identity. */
  function browser() {
    const stored = { distinctId: '' };
    const events: string[] = [];
    let resets = 0;
    const load = () =>
      createPostHogWebTransport<ProductEvent>({
        apiKey: 'phc_key',
        apiHost: 'https://posthog.example.test',
        initializer: (_key, { bootstrap }) => {
          stored.distinctId = bootstrap?.distinctID ?? stored.distinctId;
          return {
            ...createMockClient().client,
            capture: () => events.push(stored.distinctId),
            identify: (id) => (stored.distinctId = id),
            reset: () => (stored.distinctId = `fresh-${String(++resets)}`),
          };
        },
      });
    return { events, load };
  }

  it.each(['same page', 'reloaded page'])('records a visitor as nobody else, %s', async (page) => {
    const { events, load } = browser();
    const storage = new InMemoryAnalyticsStorage();
    const options = {
      context,
      allowlist: { onboarding_started: ['source'] },
      storage,
      development: false,
    } as const;
    const alice = new AnalyticsClient<ProductEvent>({ ...options, transport: load() });
    const started: ProductEvent = { name: 'onboarding_started', properties: { source: 'organic' } };
    alice.setConsent('granted');
    alice.identify(USER_ID);
    alice.capture(started);
    await alice.flush();
    alice.setConsent('unknown');
    alice.reset();

    const visitor =
      page === 'same page'
        ? alice
        : new AnalyticsClient<ProductEvent>({ ...options, transport: load() });
    visitor.setConsent('granted');
    visitor.capture(started);
    await visitor.flush();

    expect(events).toEqual([USER_ID, 'fresh-1']);
  });

  it('gives the installed PostHog SDK a fresh distinct ID', async () => {
    const posthog = new PostHog();
    posthog.init('phc_identity', {
      api_host: 'https://posthog.example.test',
      persistence: 'memory',
      opt_out_capturing_by_default: true,
      autocapture: false,
      capture_pageview: false,
      disable_session_recording: true,
      advanced_disable_flags: true,
    });
    const transport = new PostHogWebTransport<ProductEvent>(posthog);
    await transport.send(lifecycleEnvelopes().slice(1, 2));
    expect(posthog.get_distinct_id()).toBe(USER_ID);

    await transport.send([
      { type: 'reset', captured_at: CAPTURED_AT, previous_anonymous_id: ANONYMOUS_ID },
    ]);
    expect([USER_ID, ANONYMOUS_ID, '']).not.toContain(posthog.get_distinct_id());
  });

  it('rejects a reset that a withdrawal interrupted', async () => {
    const posthog = createMockClient();
    const transport = new PostHogWebTransport<ProductEvent>(() => Promise.resolve(posthog.client));
    const sending = transport.send(lifecycleEnvelopes().slice(3));
    void transport.clearPending();
    await expect(sending).rejects.toThrow('identity reset');
    expect(posthog.reset).not.toHaveBeenCalled();
  });
});
