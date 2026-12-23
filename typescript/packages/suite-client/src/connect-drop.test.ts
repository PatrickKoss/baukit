// @vitest-environment jsdom
import type { OAuthSessionResult } from '@baukit/integrations-client';
import { describe, expect, it, vi } from 'vitest';

import {
  FakeSuiteServer,
  link,
  memoryOAuthStorage,
  ORIGIN,
  runtimeFixture,
  settle,
} from './test-support/fixture.js';

const START = 'POST /suite/links';

function connecting(platform: 'web' | 'native', storage = memoryOAuthStorage(), nonce?: string) {
  const server = new FakeSuiteServer();
  let close: (result: OAuthSessionResult) => void = () => undefined;
  const opened = vi.fn();
  const runtime = runtimeFixture(server, {
    platform,
    storage,
    ...(nonce === undefined ? {} : { randomUUID: () => nonce }),
    navigate: opened,
    native: {
      run: ({ authorizationUrl }) => {
        opened(authorizationUrl);
        return new Promise((resolve) => {
          close = resolve;
        });
      },
      cancel: () => undefined,
    },
  });
  return {
    opened,
    runtime,
    server,
    storage,
    returnFromBrowser: (state: string) => {
      close({
        type: 'success',
        returnUrl: `${ORIGIN}/linked?state=${state}&request=request&code=code`,
      });
    },
  };
}

describe.each(['web', 'native'] as const)(
  'leaving a %s screen while a connect starts',
  (platform) => {
    it('opens nothing, keeps no record and shows no message', async () => {
      const { opened, runtime, server, storage } = connecting(platform);
      const drop = new AbortController();
      server.holdNext = 1;
      const result = runtime.store.connect('beta', { signal: drop.signal });
      await settle();
      expect(server.requests).toContain(START);

      drop.abort();
      await expect(result).resolves.toBe('skipped');
      server.held[0]?.release();
      await settle();

      expect(opened).not.toHaveBeenCalled();
      expect(storage.current()).toBeNull();
      expect(runtime.store.getSnapshot()).toMatchObject({
        busyPeer: null,
        busyAction: null,
        loading: false,
        notice: null,
        error: null,
      });
    });

    it('lets the user connect again while the dropped request still runs', async () => {
      const { opened, runtime, server, storage } = connecting(platform);
      const drop = new AbortController();
      server.holdNext = 1;
      const dropped = runtime.store.connect('beta', { signal: drop.signal });
      await settle();
      drop.abort();
      await dropped;

      void runtime.store.connect('beta');
      await settle();
      server.held[0]?.release();
      await settle();

      expect(opened).toHaveBeenCalledTimes(1);
      expect(storage.current()).not.toBeNull();
      expect(runtime.store.getSnapshot().busyPeer).toBe('beta');
    });

    it('shows no message when the start fails after the user left', async () => {
      const { opened, runtime, server, storage } = connecting(platform);
      const drop = new AbortController();
      server.holdNext = 1;
      const dropped = runtime.store.connect('beta', { signal: drop.signal });
      await settle();
      drop.abort();
      server.held[0]?.fail('rate_limited');
      await expect(dropped).resolves.toBe('skipped');
      expect(storage.current()).toBeNull();
      expect(runtime.store.getSnapshot()).toMatchObject({ notice: null, error: null });

      void runtime.store.connect('beta');
      await settle();
      expect(opened).toHaveBeenCalledTimes(1);
    });

    it.each(['session', 'connected'] as const)(
      'starts an attempt of its own for another app through %s',
      async (caller) => {
        const { opened, runtime, server, storage } = connecting(platform);
        const drop = new AbortController();
        server.holdNext = 1;
        void runtime[caller].connect('beta', { signal: drop.signal });
        await settle();
        drop.abort();
        await settle();

        void runtime[caller].connect('gamma');
        await settle();
        server.held[0]?.release();
        await settle();

        expect(server.requests.filter((request) => request === START)).toHaveLength(2);
        expect(opened).toHaveBeenCalledTimes(1);
        expect(storage.current()?.stateNonce).toBe('uuid-2');
      },
    );

    it('keeps the record of the next account in a storage that both share', async () => {
      const { opened, runtime, server, storage } = connecting(platform);
      const next = connecting(platform, storage, 'next');
      server.holdNext = 1;
      void runtime.store.connect('beta');
      await settle();

      runtime.deactivate();
      void next.runtime.store.connect('beta');
      await settle();
      server.held[0]?.release();
      await settle();

      expect(opened).not.toHaveBeenCalled();
      expect(next.opened).toHaveBeenCalledTimes(1);
      expect(storage.current()?.stateNonce).toBe('next');
    });

    it('loads the list that the dropped connect had made old', async () => {
      const { runtime, server } = connecting(platform);
      const drop = new AbortController();
      server.holdNext = 3;
      void runtime.store.load();
      const result = runtime.store.connect('beta', { signal: drop.signal });
      await settle();
      drop.abort();
      await result;

      expect(runtime.store.getSnapshot()).toMatchObject({ loading: false, links: [link] });
    });

    it('ends with an account change', async () => {
      const { opened, runtime, server, storage } = connecting(platform);
      server.holdNext = 1;
      const result = runtime.store.connect('beta');
      await settle();

      runtime.deactivate();
      await settle();
      expect(storage.current()).toBeNull();
      server.held[0]?.release();
      await expect(result).resolves.toBe('skipped');
      expect(opened).not.toHaveBeenCalled();
    });
  },
);

describe('a connect whose window is open', () => {
  it('ends as connected when the window took the focus from the screen', async () => {
    const { opened, runtime, returnFromBrowser, storage } = connecting('native');
    const drop = new AbortController();
    const result = runtime.store.connect('beta', { signal: drop.signal });
    await settle();
    expect(opened).toHaveBeenCalledTimes(1);

    drop.abort();
    returnFromBrowser('uuid-1');

    await expect(result).resolves.toBe('done');
    expect(runtime.store.getSnapshot().notice).toEqual({ kind: 'connected', peerApp: 'beta' });
    expect(storage.current()).toBeNull();
  });

  it('keeps its record for the return when a redirect already leaves the page', async () => {
    const { opened, runtime, storage } = connecting('web');
    const drop = new AbortController();
    void runtime.store.connect('beta', { signal: drop.signal });
    await settle();
    expect(opened).toHaveBeenCalledTimes(1);

    drop.abort();
    await settle();

    expect(storage.current()?.stateNonce).toBe('uuid-1');
    await expect(
      runtime.session.handleRedirect(
        `${ORIGIN}/suite/linked?state=uuid-1&request=request&code=code`,
      ),
    ).resolves.toEqual({ type: 'connected', requestId: 'request', link });
  });
});

it('puts ConnectedApps back into the state before a dropped connect', async () => {
  const { runtime, server } = connecting('web');
  const before = await runtime.connected.load();
  const drop = new AbortController();
  server.holdNext = 1;
  const result = runtime.connected.connect('beta', { signal: drop.signal });
  await settle();
  drop.abort();
  await expect(result).resolves.toEqual(before);
});
