import { createApiFetch, MockFetch } from '@baukit/api-runtime';
import { describe, expect, it } from 'vitest';
import {
  createSuiteOAuthStorage,
  SuiteFlowError,
  suiteFetchTransport,
  type SuiteRuntimeOptions,
} from './index.js';
import { FakeSuiteServer, link, runtimeFixture, settle } from './test-support/fixture.js';

const LIMITED = { code: 'rate_limited', message: '', requestId: 'request-1', details: {} };

function fixture(options: Partial<SuiteRuntimeOptions> = {}) {
  const server = new FakeSuiteServer();
  const runtime = runtimeFixture(server, options);
  return { server, runtime, store: runtime.store, read: () => runtime.store.getSnapshot() };
}

function nativeFixture(result: 'success' | 'cancelled' | 'denied' | 'locked') {
  let nonce = '';
  const base = fixture({
    platform: 'native',
    origin: 'alpha://suite',
    randomUUID: () => {
      nonce = `${nonce}n`;
      return nonce;
    },
    native: {
      run: ({ returnUrl }) => {
        if (result === 'cancelled') return Promise.resolve({ type: 'cancelled' });
        if (result === 'locked') return Promise.reject(new SuiteFlowError('native_session_locked'));
        const outcome = result === 'denied' ? 'status=denied' : 'request=request&code=code';
        return Promise.resolve({
          type: 'success',
          returnUrl: `${returnUrl}?state=${nonce}&${outcome}`,
        });
      },
      cancel: () => undefined,
    },
  });
  return base;
}

describe('SuiteConnectedAppsStore', () => {
  it('shows a disconnected app as disconnected when an older load ends last', async () => {
    const { server, store, read } = fixture();
    await store.load();
    server.holdNext = 2;
    const oldLoad = store.load();
    await settle();

    await store.run('beta', 'disconnected', (client) => client.disconnect(link.id));
    expect(read()).toMatchObject({ links: [], notice: { kind: 'disconnected', peerApp: 'beta' } });

    for (const request of server.held) request.release();
    await oldLoad;
    expect(read()).toMatchObject({ links: [], loading: false, busyPeer: null });
  });

  it('tells the caller how an operation ended and names the running one', async () => {
    const { server, runtime, store, read } = fixture();
    await store.load();
    let finish = (): void => undefined;
    const pending = new Promise<void>((resolve) => {
      finish = resolve;
    });
    const first = store.run('beta', 'tested', () => pending);
    expect(read()).toMatchObject({ busyPeer: 'beta', busyAction: 'tested' });
    await expect(store.connect('beta')).resolves.toBe('skipped');
    finish();
    await expect(first).resolves.toBe('done');
    expect(read()).toMatchObject({ busyPeer: null, busyAction: null });

    server.failNext('DELETE /suite/links/link', 'rate_limited');
    const disconnect = () =>
      store.run('beta', 'disconnected', (client) => client.disconnect(link.id));
    await expect(disconnect()).resolves.toBe('failed');
    server.holdNext = 1;
    const dropped = disconnect();
    await settle();
    runtime.deactivate();
    server.held[0]?.release();
    await expect(dropped).resolves.toBe('skipped');
  });

  it('does not take the list of an older load while an operation runs', async () => {
    const { server, store, read } = fixture();
    await store.load();
    server.links = [];
    server.holdNext = 2;
    const oldLoad = store.load();
    await settle();
    let finish = (): void => undefined;
    const operation = store.run(
      'beta',
      'tested',
      () =>
        new Promise<void>((resolve) => {
          finish = resolve;
        }),
    );
    for (const request of server.held) request.release();
    await oldLoad;
    expect(read()).toMatchObject({ links: [{ id: 'link' }], busyPeer: 'beta' });
    finish();
    await operation;
    expect(read()).toMatchObject({ links: [], busyPeer: null });
  });

  it('drops a load that began while an operation ran', async () => {
    const { server, store, read } = fixture();
    await store.load();
    let finish = (): void => undefined;
    const operation = store.run('beta', 'disconnected', async (client) => {
      await new Promise<void>((resolve) => {
        finish = resolve;
      });
      await client.disconnect(link.id);
    });
    server.holdNext = 2;
    const during = store.load();
    await settle();
    finish();
    await operation;
    for (const request of server.held) request.release();
    await during;
    expect(read().links).toEqual([]);
  });

  it('keeps the newest of two loads', async () => {
    const { server, store, read } = fixture();
    server.holdNext = 2;
    const oldLoad = store.load();
    await settle();
    server.links = [];
    await store.load();
    for (const request of server.held) request.release();
    await oldLoad;
    expect(read()).toMatchObject({ links: [], loading: false });
  });

  it.each(['cancelled', 'denied'] as const)('keeps the list after a %s connect', async (kind) => {
    const { store, read } = nativeFixture(kind);
    await store.load();
    await store.connect('beta');
    expect(read()).toMatchObject({
      peers: [{ id: 'beta' }],
      links: [{ id: 'link' }],
      notice: { kind, peerApp: 'beta' },
      error: null,
      busyPeer: null,
    });
    expect(store.takeAnnouncement()).toBeNull();
  });

  it('keeps the list and the error details after a failed operation', async () => {
    const { server, store, read } = fixture();
    await store.load();
    server.failNext('DELETE /suite/links/link', 'suite_replay_throttled', { retryAfter: 5 });
    await store.run('beta', 'disconnected', (client) => client.disconnect(link.id));
    const failed = {
      links: [{ id: 'link' }],
      notice: null,
      error: { source: 'action', code: 'suite_replay_throttled', details: { retryAfter: 5 } },
    };
    expect(read()).toMatchObject(failed);

    await store.load();
    expect(read()).toMatchObject(failed);
    store.clearError();
    expect(read().error).toBeNull();
  });

  it.each([
    {
      what: 'the whole wait',
      body: { error: LIMITED },
      headers: { 'retry-after': '3600' },
      failure: { code: 'rate_limited', details: {}, retryAfterMs: 3_600_000 },
    },
    {
      what: 'no wait without the header',
      body: { error: LIMITED },
      headers: {},
      failure: { code: 'rate_limited', details: {} },
    },
    {
      what: 'the whole wait without an envelope',
      body: 'busy',
      headers: { 'retry-after': '3600' },
      failure: { code: 'suite_unavailable', retryAfterMs: 3_600_000 },
    },
  ])('names $what of a limited load', async ({ body, headers, failure }) => {
    const network = new MockFetch();
    for (let request = 0; request < 2; request += 1) {
      network.enqueue(Response.json(body, { status: 429, headers }));
    }
    const fetch = createApiFetch({
      baseUrl: 'https://api.example',
      environment: 'test',
      fetch: network.fetch,
      sessionSubject: () => 'account',
    });
    const { store, read } = fixture({ transport: suiteFetchTransport({ fetch, basePath: '' }) });

    await store.load();

    expect(read().error).toEqual({ source: 'load', ...failure });
  });

  it('clears a load error with the next good load', async () => {
    const { server, store, read } = fixture();
    await store.load();
    server.failNext('GET /suite/links', 'rate_limited');
    await store.load();
    expect(read()).toMatchObject({
      links: [{ id: 'link' }],
      error: { source: 'load', code: 'rate_limited' },
    });
    await store.load();
    expect(read().error).toBeNull();
  });

  it('connects natively, reloads and announces once', async () => {
    const { server, store, read } = nativeFixture('success');
    server.links = [];
    await store.load();
    await store.connect('beta');
    expect(read()).toMatchObject({
      links: [{ id: 'link' }],
      notice: { kind: 'connected', peerApp: 'beta' },
    });
    expect(store.takeAnnouncement()).toEqual({ kind: 'connected', peerApp: 'beta' });
    expect(store.takeAnnouncement()).toBeNull();
  });

  it('reports a native result that is neither a success nor a cancellation', async () => {
    const { store, read } = nativeFixture('locked');
    await store.connect('beta');
    expect(read()).toMatchObject({ error: { code: 'native_session_locked' }, notice: null });
  });

  it('runs one operation at a time', async () => {
    const { server, store } = fixture();
    const disconnect = () =>
      store.run('beta', 'disconnected', (client) => client.disconnect(link.id));
    await Promise.all([disconnect(), disconnect()]);
    expect(server.requests.filter((request) => request.startsWith('DELETE'))).toHaveLength(1);
  });

  it('tells a server without other apps from a failed load', async () => {
    const { server, store, read } = fixture();
    server.peers = [];
    server.failNext('GET /suite/links', 'suite_disabled');
    await store.load();
    expect(read()).toMatchObject({ standalone: true, peers: [], links: [], error: null });

    server.failNext('GET /suite/peers', 'suite_unavailable');
    await store.load();
    expect(read()).toMatchObject({ error: { source: 'load', code: 'suite_unavailable' } });
  });

  it('shows the error of a redirect with its details', () => {
    const { runtime, store, read } = fixture();
    const details = { product: 'beta' };
    store.receiveNotice(runtime.navigation.createSuiteErrorNotice('suite_rejected', details));
    expect(read().error).toEqual({ source: 'action', code: 'suite_rejected', details });
    expect(store.takeAnnouncement()).toBeNull();
  });

  it('shows a connection that a redirect completed and ignores the token after that', () => {
    const { runtime, store, read } = fixture();
    const token = runtime.navigation.createSuiteConnectionNotice('request');
    store.receiveNotice(token);
    store.receiveNotice(token);
    expect(read().notice).toEqual({ kind: 'connected', peerApp: null });
    expect(store.takeAnnouncement()).toEqual({ kind: 'connected', peerApp: null });
  });
});

describe('a replaced account', () => {
  it('gets no list, no error and no notice from the account before it', async () => {
    const server = new FakeSuiteServer();
    let current = 'a';
    const first = runtimeFixture(server, { isCurrentIdentity: () => current === 'a' });
    server.holdNext = 2;
    const load = first.store.load();
    await settle();

    current = 'b';
    const second = runtimeFixture(server, { isCurrentIdentity: () => current === 'b' });
    first.deactivate();
    const before = first.store.getSnapshot();
    for (const request of server.held) request.release();
    await load;

    expect(first.store.getSnapshot()).toBe(before);
    expect(before).toMatchObject({ peers: null, loading: false, error: null });
    expect(second.store.getSnapshot()).toMatchObject({ peers: null, error: null });
  });

  it('gets no list of the account before it while the page still shows that account', async () => {
    let current = true;
    const { server, store, read } = fixture({ isCurrentIdentity: () => current });
    server.holdNext = 2;
    const load = store.load();
    await settle();
    current = false;
    for (const request of server.held) request.release();
    await load;
    expect(read()).toMatchObject({ peers: null, links: [], error: { code: 'unauthenticated' } });
  });

  it.each(['answers', 'fails'])('sees unauthenticated when a request %s late', async (outcome) => {
    const server = new FakeSuiteServer();
    let current = true;
    const { client } = runtimeFixture(server, {
      isCurrentIdentity: () => Promise.resolve(current),
    });
    server.holdNext = 1;
    const request = client.peers();
    const rejected = expect(request).rejects.toMatchObject({ code: 'unauthenticated' });
    await settle();
    current = false;
    if (outcome === 'answers') server.held[0]?.release();
    else server.held[0]?.fail('rate_limited');
    await rejected;

    const sent = server.requests.length;
    await expect(client.peers()).rejects.toMatchObject({ code: 'unauthenticated' });
    expect(server.requests).toHaveLength(sent);
  });

  it('reports an erased profile also when the request ended the session', async () => {
    const server = new FakeSuiteServer();
    let current = true;
    const { client } = runtimeFixture(server, { isCurrentIdentity: () => current });
    server.onRequest = () => {
      current = false;
    };
    server.failNext('GET /suite/peers', 'profile_erased');
    await expect(client.peers()).rejects.toMatchObject({ code: 'profile_erased' });
  });

  it('works again when the same runtime is activated again', async () => {
    const { runtime, store, read } = fixture();
    runtime.deactivate();
    await store.load();
    expect(read().peers).toBeNull();
    runtime.activate();
    await store.load();
    expect(read().peers).toHaveLength(1);
  });

  it('cannot redeem the code of another account', async () => {
    const entries = new Map<string, string>();
    const port = {
      get: (key: string) => Promise.resolve(entries.get(key) ?? null),
      set: (key: string, value: string) => Promise.resolve(void entries.set(key, value)),
      delete: (key: string) => Promise.resolve(void entries.delete(key)),
    };
    const server = new FakeSuiteServer();
    const runtimeOf = (subject: string) =>
      runtimeFixture(server, {
        storage: createSuiteOAuthStorage(port, { product: 'alpha', subject }),
      });
    void runtimeOf('a').store.connect('beta');
    await settle();

    const callback = 'https://alpha.example/suite/linked?state=uuid-1&request=request&code=code';
    await expect(runtimeOf('b').session.handleRedirect(callback)).rejects.toMatchObject({
      code: 'suite_code_invalid',
    });
    await expect(runtimeOf('a').session.handleRedirect(callback)).resolves.toMatchObject({
      type: 'connected',
    });
  });
});
