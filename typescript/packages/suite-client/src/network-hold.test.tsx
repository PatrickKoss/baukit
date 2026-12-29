// @vitest-environment jsdom
import { createApiFetch, MockFetch } from '@baukit/api-runtime';
import { act, cleanup, renderHook } from '@testing-library/react';
import type { ReactNode } from 'react';
import { afterEach, describe, expect, it } from 'vitest';
import { suiteFetchTransport } from './index.js';
import { SuiteRuntimeProvider, useConnectedApps, useSuiteRefreshOnResume } from './react.js';
import { FakeSuiteServer, link, peer, runtimeFixture } from './test-support/fixture.js';
import { settled } from './test-support/page.js';

afterEach(cleanup);

/** A runtime whose first two requests fail in the network, which holds the origin for 30 seconds. */
function heldRuntime() {
  const network = new MockFetch()
    .enqueue(new TypeError('offline'))
    .enqueue(new TypeError('offline'));
  const fetch = createApiFetch({
    baseUrl: 'https://api.example',
    environment: 'test',
    fetch: network.fetch,
    retry: false,
    cooldown: { networkFailureThreshold: 1, networkFailureCooldownMs: 30_000, random: () => 0 },
    now: () => 0,
    sessionSubject: () => 'account',
  });
  const transport = suiteFetchTransport({ fetch, basePath: '' });
  return { network, runtime: runtimeFixture(new FakeSuiteServer(), { transport }) };
}

describe('connected apps while network failures hold the origin', () => {
  it('sends the requests of a press and none for a load that the app starts itself', async () => {
    const { network, runtime } = heldRuntime();
    let resume = (): void => undefined;
    const subscribe = (onResume: () => void) => {
      resume = onResume;
      return () => undefined;
    };
    const wrapper = ({ children }: { readonly children: ReactNode }): ReactNode => (
      <SuiteRuntimeProvider runtime={runtime}>{children}</SuiteRuntimeProvider>
    );
    const { result } = renderHook(
      () => {
        useSuiteRefreshOnResume(subscribe);
        return useConnectedApps();
      },
      { wrapper },
    );
    await settled();
    expect(network.requests).toHaveLength(2);
    expect(result.current.error).toMatchObject({ source: 'load' });

    act(() => {
      resume();
    });
    await settled();
    await act(() => result.current.load());
    expect(network.requests).toHaveLength(2);

    network.enqueueJson([peer]).enqueueJson([link]);
    await act(() => result.current.load({ passNetworkHold: true }));
    expect(network.requests).toHaveLength(4);
    expect(result.current).toMatchObject({ peers: [{ id: 'beta' }], error: null });
  });
});
