import { describe, expect, it } from 'vitest';

import { AnalyticsClient } from './client.js';
import { InMemoryAnalyticsStorage } from './storage.js';
import type { AnalyticsClientOptions, AnalyticsEnvelope, Transport } from './types.js';

interface StepEvent {
  name: 'step_viewed';
  properties: { step: number };
}

const ALICE = '10000000-0000-4000-8000-000000000001';

class RecordingTransport implements Transport<StepEvent> {
  public readonly sent: AnalyticsEnvelope<StepEvent>[] = [];
  public fail: (batch: readonly AnalyticsEnvelope<StepEvent>[]) => boolean = () => false;

  public send(batch: readonly AnalyticsEnvelope<StepEvent>[]): void {
    if (this.fail(batch)) {
      throw new Error('provider unavailable');
    }
    this.sent.push(...batch);
  }

  public take(): string[] {
    return this.sent.splice(0).map(({ type }) => type);
  }
}

function createClient(
  overrides: Partial<AnalyticsClientOptions<StepEvent>>,
): AnalyticsClient<StepEvent> {
  return new AnalyticsClient<StepEvent>({
    context: {
      schema_version: 1,
      app: 'example-app',
      app_version: '1.0.0',
      platform: 'web',
      environment: 'test',
      locale: 'en-GB',
    },
    allowlist: { step_viewed: ['step'] },
    development: false,
    flushBatchSize: 100,
    flushIntervalMs: 60_000,
    maxRetries: 0,
    globalPrivacyControl: false,
    ...overrides,
  });
}

function view(client: AnalyticsClient<StepEvent>): void {
  client.capture({ name: 'step_viewed', properties: { step: 1 } });
}

async function signedInAlice(overrides: Partial<AnalyticsClientOptions<StepEvent>> = {}) {
  const transport = new RecordingTransport();
  const storage = new InMemoryAnalyticsStorage();
  const client = createClient({ transport, storage, ...overrides });
  client.setConsent('granted');
  client.identify(ALICE);
  await client.flush();
  transport.take();
  return { client, storage, transport };
}

describe('a reset the provider is owed', () => {
  it('goes out first after the next grant, also after a restart, without the IDs of Alice', async () => {
    const { client, storage, transport } = await signedInAlice();
    const aliceAnonymousId = client.anonymousId;
    client.setConsent('unknown');
    client.reset();
    expect(JSON.stringify(storage.snapshot())).not.toContain(ALICE);

    const visitor = createClient({ transport, storage });
    visitor.setConsent('granted');
    view(visitor);
    await visitor.flush();

    expect(transport.sent[0]).toEqual({
      type: 'reset',
      captured_at: expect.any(String) as string,
      previous_anonymous_id: visitor.anonymousId,
    });
    expect(visitor.anonymousId).not.toBe(aliceAnonymousId);
    expect(transport.take()).toEqual(['reset', 'capture']);

    view(visitor);
    await visitor.flush();
    const next = createClient({ transport, storage });
    view(next);
    await next.flush();
    expect(transport.take()).toEqual(['capture', 'capture']);
  });

  it('survives a consented reset that was still queued when the app closed', async () => {
    const { client, storage, transport } = await signedInAlice();
    client.reset();

    const visitor = createClient({ transport, storage });
    view(visitor);
    await visitor.flush();
    expect(transport.take()).toEqual(['reset', 'capture']);
  });

  it('survives withdrawals before the flush', async () => {
    const { client, transport } = await signedInAlice();
    client.reset();
    client.setConsent('unknown');
    client.setConsent('granted');
    view(client);
    client.setConsent('denied');
    client.setConsent('granted');
    view(client);
    await client.flush();
    expect(transport.take()).toEqual(['reset', 'capture']);
  });

  it('survives a full queue', async () => {
    const { client, transport } = await signedInAlice({ maxQueueSize: 2 });
    client.reset();
    view(client);
    view(client);
    await client.flush();
    expect(transport.take()).toEqual(['reset', 'capture', 'capture']);
  });

  it('holds events back until the provider applied the reset', async () => {
    const { client, transport } = await signedInAlice();
    transport.fail = (batch) => batch.some(({ type }) => type === 'reset');
    client.reset();
    view(client);
    await client.flush();
    await client.flush();
    expect(transport.take()).toEqual([]);
    expect(client.pendingCount).toBe(1);

    transport.fail = () => false;
    await client.flush();
    expect(transport.take()).toEqual(['reset', 'capture']);
  });

  it('follows a batch the transport already had when consent ended', async () => {
    const order: string[] = [];
    let release: () => void = () => undefined;
    const transport: Transport<StepEvent> = {
      async send(batch) {
        if (batch.some(({ type }) => type === 'identify')) {
          await new Promise<void>((resolve) => {
            release = resolve;
          });
        }
        order.push(...batch.map(({ type }) => type));
      },
    };
    const client = createClient({ transport });
    client.setConsent('granted');
    client.identify(ALICE);
    const flushing = client.flush();
    client.setConsent('unknown');
    client.reset();
    client.setConsent('granted');
    view(client);
    release();
    await flushing;
    expect(order).toEqual(['identify', 'reset', 'capture']);
  });

  it('drops events queued before Global Privacy Control came on', async () => {
    let optedOut = false;
    const { client, transport } = await signedInAlice({ globalPrivacyControl: () => optedOut });
    view(client);
    optedOut = true;
    client.reset();
    optedOut = false;
    view(client);
    await client.flush();
    expect(transport.take()).toEqual(['reset', 'capture']);
  });

  it('sends nothing on a fresh device until a visitor grants', async () => {
    const transport = new RecordingTransport();
    const client = createClient({ transport });
    client.reset();
    await client.flush();
    client.setConsent('granted');
    await client.flush();
    expect(transport.take()).toEqual([]);
    view(client);
    await client.flush();
    expect(transport.take()).toEqual(['reset', 'capture']);
  });
});
