// @vitest-environment jsdom
import { createApiFetch, MockFetch } from '@baukit/api-runtime';
import { act, cleanup, renderHook } from '@testing-library/react';
import type { ReactNode } from 'react';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { suiteFetchTransport } from './index.js';
import {
  SuiteRuntimeProvider,
  useConnectedApps,
  useSuiteAuthorize,
  useSuiteLinked,
  useSuiteRefreshOnResume,
} from './react.js';
import {
  AUTHORIZE_QUERY,
  FakeSuiteServer,
  link,
  ORIGIN,
  peer,
  preview,
  runtimeFixture,
} from './test-support/fixture.js';
import { settled } from './test-support/page.js';

beforeEach(() => {
  globalThis.sessionStorage.clear();
});
afterEach(cleanup);

/** A runtime that one failed request in the network holds back for 30 seconds. */
function runtimeOn(network: MockFetch) {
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
  const runtime = runtimeFixture(new FakeSuiteServer(), { transport });
  const wrapper = ({ children }: { readonly children: ReactNode }): ReactNode => (
    <SuiteRuntimeProvider runtime={runtime}>{children}</SuiteRuntimeProvider>
  );
  return { runtime, wrapper };
}

describe('connected apps while network failures hold the origin', () => {
  it('sends the requests of a press and none for a load that the app starts itself', async () => {
    const network = new MockFetch()
      .enqueue(new TypeError('offline'))
      .enqueue(new TypeError('offline'));
    const { wrapper } = runtimeOn(network);
    let resume = (): void => undefined;
    const subscribe = (onResume: () => void) => {
      resume = onResume;
      return () => undefined;
    };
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

const auth = {
  signIn: () => Promise.resolve(),
  signOut: () => Promise.resolve(),
  displayName: () => Promise.resolve(null),
};

describe('useSuiteAuthorize while network failures hold the origin', () => {
  it('sends the requests of retry and none for a page that loads by itself', async () => {
    const network = new MockFetch().enqueue(new TypeError('offline'));
    const { wrapper } = runtimeOn(network);
    const usePage = () =>
      useSuiteAuthorize({ query: AUTHORIZE_QUERY, restoring: false, signedIn: true, auth });
    renderHook(usePage, { wrapper }).unmount();
    await settled();
    const { result } = renderHook(usePage, { wrapper });
    await settled();
    expect(network.requests).toHaveLength(1);
    expect(result.current.state.type).toBe('failed');

    network
      .enqueueJson({ ...preview, autoApprove: true })
      .enqueueJson({ redirectUrl: 'https://beta.example/approved' });
    act(() => {
      result.current.retry();
    });
    await settled();
    expect(network.requests).toHaveLength(3);
    expect(result.current.state.type).toBe('redirect');
  });
});

describe('useSuiteLinked while network failures hold the origin', () => {
  it.each([
    { pressed: true, sent: 1 },
    { pressed: false, sent: 0 },
  ])('completes the connection after a sign-in, pressed $pressed', async ({ pressed, sent }) => {
    const network = new MockFetch()
      .enqueueJson({ requestId: 'request', authorizeUrl: 'https://beta.example/suite/authorize' })
      .enqueue(new TypeError('offline'))
      .enqueueJson(link);
    const { runtime, wrapper } = runtimeOn(network);
    void runtime.session.connect('beta');
    await settled();
    await expect(runtime.client.list()).rejects.toThrow();
    const { result, rerender } = renderHook(
      ({ signedIn }) =>
        useSuiteLinked({
          url: `${ORIGIN}/suite/linked?state=uuid-1&request=request&code=code`,
          restoring: false,
          signedIn,
          auth: { signIn: () => Promise.reject(new Error('closed')) },
          onConnectedApps: () => undefined,
        }),
      { wrapper, initialProps: { signedIn: false } },
    );
    await settled();
    expect(result.current.state.type).toBe('failed');
    if (pressed) {
      act(() => {
        result.current.retry();
      });
    }
    await settled();
    rerender({ signedIn: true });
    await settled();
    const completions = network.requests.filter(({ url }) => url.endsWith('/complete'));
    expect(completions).toHaveLength(sent);
  });
});
