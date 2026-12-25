// @vitest-environment jsdom
import { act, cleanup, render, renderHook } from '@testing-library/react';
import type { ReactNode } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { SuiteAppsNotice } from './index.js';
import {
  SuiteRuntimeProvider,
  useConnectedApps,
  useSuiteLinked,
  useSuiteRefreshOnResume,
} from './react.js';
import { FakeSuiteServer, link, ORIGIN, runtimeFixture } from './test-support/fixture.js';
import { renderPage, settled } from './test-support/page.js';

beforeEach(() => {
  globalThis.sessionStorage.clear();
});
afterEach(cleanup);

describe('useSuiteLinked', () => {
  const CALLBACK = `${ORIGIN}/suite/linked?state=uuid-1&request=request&code=code`;

  function linkedPage(strict = false, url = CALLBACK) {
    const signIn = vi.fn((_returnPath: string) => Promise.resolve());
    const onConnectedApps = vi.fn<(token: string | undefined) => void>();
    const page = renderPage(
      (signedIn, restoring) =>
        useSuiteLinked({ url, restoring, signedIn, auth: { signIn }, onConnectedApps }),
      strict,
    );
    return { ...page, signIn, onConnectedApps };
  }

  it.each([false, true])('completes the link once, strict %s', async (strict) => {
    const { mount, server, signInAs, runtime, onConnectedApps, signIn } = linkedPage(strict);
    signInAs('a');
    void runtime().session.connect('beta');
    await settled();
    globalThis.history.replaceState(null, '', '/suite/linked?state=uuid-1&code=code');
    mount();
    await settled();

    expect(globalThis.location.search).toBe('');
    expect(server.requests.filter((request) => request.endsWith('/complete'))).toHaveLength(1);
    expect(onConnectedApps).toHaveBeenCalledTimes(1);
    expect(signIn).not.toHaveBeenCalled();
    runtime().store.receiveNotice(onConnectedApps.mock.calls[0]?.[0] ?? '');
    expect(runtime().store.getSnapshot()).toMatchObject({ notice: { kind: 'connected' } });
  });

  it('completes the callback of the next connection when the page stays open for it', async () => {
    let url = `${ORIGIN}/suite/linked?state=stopped&request=stopped&code=stopped`;
    const onConnectedApps = vi.fn<(token: string | undefined) => void>();
    const { mount, server, signInAs, runtime } = renderPage((signedIn, restoring) =>
      useSuiteLinked({
        url,
        restoring,
        signedIn,
        auth: { signIn: () => Promise.reject(new Error('stopped')) },
        onConnectedApps,
      }),
    );
    const { result, rerender } = mount();
    await settled();
    expect(result.current.state.type).toBe('failed');

    signInAs('a');
    void runtime().session.connect('beta');
    await settled();
    url = CALLBACK;
    rerender();
    await settled();
    expect(server.requests.filter((request) => request.endsWith('/complete'))).toHaveLength(1);
    runtime().store.receiveNotice(onConnectedApps.mock.calls.at(-1)?.[0] ?? '');
    expect(runtime().store.getSnapshot()).toMatchObject({ notice: { kind: 'connected' } });
  });

  it('signs in once without the one-time code in the return path, and again on retry', async () => {
    const { mount, signIn } = linkedPage();
    mount();
    await settled();
    cleanup();
    const { result } = mount();
    await settled();
    const path = '/suite/linked';
    expect(signIn.mock.calls).toEqual([[path]]);
    expect(result.current.state).toEqual({ type: 'failed', code: 'unauthenticated' });
    const { sessionStorage } = globalThis;
    const keys = Array.from({ length: sessionStorage.length }, (_, index) =>
      sessionStorage.key(index),
    );
    expect(keys).toEqual(['suite.login./suite/linked?state=uuid-1']);

    act(() => {
      result.current.retry();
    });
    await settled();
    expect(signIn.mock.calls).toEqual([[path], [path]]);
  });

  it('asks to connect again when the page opens without a code after the sign-in', async () => {
    const { mount, server, signInAs, runtime, onConnectedApps } = linkedPage(
      false,
      `${ORIGIN}/suite/linked`,
    );
    signInAs('a');
    void runtime().session.connect('beta');
    await settled();
    mount();
    await settled();

    expect(server.requests.filter((request) => request.endsWith('/complete'))).toHaveLength(0);
    expect(onConnectedApps).toHaveBeenCalledTimes(1);
    runtime().store.receiveNotice(onConnectedApps.mock.calls[0]?.[0] ?? '');
    expect(runtime().store.getSnapshot()).toMatchObject({
      notice: null,
      error: { code: 'suite_code_invalid', source: 'action' },
    });
  });

  it('opens nothing for the new account when the old one gets its answer', async () => {
    const { mount, server, signInAs, runtime, onConnectedApps, signIn } = linkedPage();
    signInAs('a');
    const first = runtime();
    void first.session.connect('beta');
    await settled();
    server.holdNext = 1;
    const { rerender } = mount();
    await settled();
    expect(server.held).toHaveLength(1);

    signInAs('b');
    rerender();
    await settled();
    onConnectedApps.mockClear();
    server.held[0]?.release();
    await settled();
    expect(onConnectedApps).not.toHaveBeenCalled();
    expect(signIn).not.toHaveBeenCalled();
    expect(first.store.getSnapshot().peers).toBeNull();
  });
});

describe('useConnectedApps', () => {
  it.each([false, true])('loads and announces each success once, strict %s', async (strict) => {
    const announced: SuiteAppsNotice[] = [];
    const onAnnounce = (notice: SuiteAppsNotice) => {
      announced.push(notice);
    };
    const tokens: string[] = [];
    const { mount, signInAs, runtime } = renderPage(
      () => useConnectedApps({ noticeToken: tokens[0], onAnnounce }),
      strict,
    );
    signInAs('a');
    tokens.push(runtime().navigation.createSuiteConnectionNotice('request'));
    const { result } = mount();
    await settled();
    expect(result.current).toMatchObject({
      peers: [{ id: 'beta' }],
      notice: { kind: 'connected' },
    });

    await act(() =>
      result.current.run('beta', 'disconnected', (client) => client.disconnect(link.id)),
    );
    expect(result.current.links).toEqual([]);
    expect(announced).toEqual([
      { kind: 'connected', peerApp: null },
      { kind: 'disconnected', peerApp: 'beta' },
    ]);
  });

  it('shows only the new account after a switch', async () => {
    const { mount, server, signInAs } = renderPage(() => useConnectedApps());
    signInAs('a');
    server.holdNext = 2;
    const { result, rerender } = mount();
    await settled();
    server.links = [];
    signInAs('b');
    rerender();
    await settled();
    for (const request of server.held) request.release();
    await settled();
    expect(result.current).toMatchObject({ links: [], error: null, loading: false });
  });

  it('ends the requests of a runtime that the provider replaced', async () => {
    const first = runtimeFixture(new FakeSuiteServer());
    let runtime = first;
    const { rerender } = renderHook(() => useConnectedApps(), {
      wrapper: ({ children }: { readonly children: ReactNode }) => (
        <SuiteRuntimeProvider runtime={runtime}>{children}</SuiteRuntimeProvider>
      ),
    });
    await settled();
    await expect(first.client.peers()).resolves.toHaveLength(1);
    runtime = runtimeFixture(new FakeSuiteServer());
    rerender();
    await expect(first.client.peers()).rejects.toMatchObject({ code: 'unauthenticated' });
    await settled();
  });

  it('clears the result also under the fake timers of a product test', async () => {
    const { store } = runtimeFixture(new FakeSuiteServer());
    await store.run('beta', 'tested', () => Promise.resolve());
    const leave = store.showResult();
    vi.useFakeTimers({ toFake: ['queueMicrotask'] });
    leave();
    await Promise.resolve();
    vi.useRealTimers();
    expect(store.getSnapshot().notice).toBeNull();
  });

  it('does not show the last result again on a return to the screen', async () => {
    const { mount, server, signInAs } = renderPage(() => useConnectedApps());
    signInAs('a');
    const first = mount();
    await settled();
    await act(() => first.result.current.run('beta', 'tested', () => Promise.resolve()));
    expect(first.result.current.notice).toEqual({ kind: 'tested', peerApp: 'beta' });
    first.unmount();
    await settled();

    const second = mount();
    await settled();
    expect(second.result.current.notice).toBeNull();
    server.failNext('DELETE /suite/links/link', 'rate_limited');
    await act(() =>
      second.result.current.run('beta', 'disconnected', (client) => client.disconnect(link.id)),
    );
    expect(second.result.current.error).toMatchObject({ code: 'rate_limited' });
    second.unmount();
    await settled();

    const third = mount();
    await settled();
    expect(third.result.current).toMatchObject({ error: null, peers: [{ id: 'beta' }] });
  });

  it('shows the result of an operation that ended while the screen was away', async () => {
    const runtime = runtimeFixture(new FakeSuiteServer());
    function Screen(): ReactNode {
      return useConnectedApps().notice?.kind;
    }
    const page = (open: boolean) => (
      <SuiteRuntimeProvider runtime={runtime}>{open ? <Screen /> : null}</SuiteRuntimeProvider>
    );
    const { container, rerender } = render(page(true));
    let finish = (): void => undefined;
    const pending = new Promise<void>((resolve) => {
      finish = resolve;
    });
    act(() => void runtime.store.run('beta', 'tested', () => pending));
    rerender(page(false));
    await settled();
    finish();
    await settled();
    rerender(page(true));
    await settled();
    expect(container.textContent).toBe('tested');
    rerender(page(false));
    await settled();
    rerender(page(true));
    await settled();
    expect(container.textContent).toBe('');
  });

  it('reloads when the user comes back', async () => {
    let resume = (): void => undefined;
    const unsubscribe = vi.fn();
    const subscribe = (onResume: () => void) => {
      resume = onResume;
      return unsubscribe;
    };
    const { mount, server, signInAs } = renderPage(() => {
      useSuiteRefreshOnResume(subscribe);
      return useConnectedApps();
    });
    signInAs('a');
    const { result, unmount } = mount();
    await settled();
    server.links = [];
    act(() => {
      resume();
    });
    await settled();
    expect(result.current.links).toEqual([]);
    unmount();
    expect(unsubscribe).toHaveBeenCalledTimes(1);
  });

  it('frees the app when Back restores the page from the back/forward cache', async () => {
    const { mount, navigate, signInAs, storage } = renderPage(() => useConnectedApps());
    signInAs('a');
    const { result } = mount();
    await settled();
    const pageShow = async (persisted: boolean) => {
      act(() => {
        globalThis.dispatchEvent(new PageTransitionEvent('pageshow', { persisted }));
      });
      await settled();
    };
    act(() => void result.current.connect('beta'));
    await settled();
    expect(navigate).toHaveBeenCalledTimes(1);

    await pageShow(false);
    expect(result.current).toMatchObject({ busyPeer: 'beta', notice: null });
    expect(storage.current()).not.toBeNull();

    await pageShow(true);
    expect(result.current).toMatchObject({
      busyPeer: null,
      notice: { kind: 'cancelled', peerApp: 'beta' },
      error: null,
    });
    expect(storage.current()).toBeNull();

    act(() => void result.current.connect('beta'));
    await settled();
    expect(navigate).toHaveBeenCalledTimes(2);
    expect(storage.current()).not.toBeNull();
    await pageShow(true);
    expect(result.current.busyPeer).toBeNull();
  });

  it('needs a provider', () => {
    expect(() => renderHook(() => useConnectedApps())).toThrow('SuiteRuntimeProvider is missing.');
  });
});
