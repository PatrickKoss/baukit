// @vitest-environment jsdom
import { act, cleanup, renderHook } from '@testing-library/react';
import { StrictMode, type ReactNode } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { SuiteAppsNotice, SuiteRuntime } from './index.js';
import {
  SuiteRuntimeProvider,
  useConnectedApps,
  useSuiteAuthorize,
  useSuiteLinked,
  useSuiteRefreshOnResume,
} from './react.js';
import {
  AUTHORIZE_PATH,
  AUTHORIZE_QUERY,
  FakeSuiteServer,
  link,
  memoryOAuthStorage,
  ORIGIN,
  preview,
  runtimeFixture,
  settle,
} from './test-support/fixture.js';

beforeEach(() => {
  globalThis.sessionStorage.clear();
});
afterEach(cleanup);

async function settled(): Promise<void> {
  await act(settle);
}

/** A product page with one account at a time, as a provider under an auth context renders it. */
function renderPage<T>(useHook: (signedIn: boolean, restoring: boolean) => T, strict = false) {
  const server = new FakeSuiteServer();
  const navigate = vi.fn<(url: string) => void>();
  const storage = memoryOAuthStorage();
  let subject: string | null = null;
  let runtime: SuiteRuntime;
  let restoring = false;
  function signInAs(next: string | null): void {
    subject = next;
    runtime = runtimeFixture(server, {
      isCurrentIdentity: () => next !== null && subject === next,
      navigate,
      storage,
    });
  }
  signInAs(null);
  const wrapper = ({ children }: { readonly children: ReactNode }): ReactNode => {
    const page = <SuiteRuntimeProvider runtime={runtime}>{children}</SuiteRuntimeProvider>;
    return strict ? <StrictMode>{page}</StrictMode> : page;
  };
  return {
    server,
    navigate,
    storage,
    signInAs,
    runtime: () => runtime,
    setRestoring: (value: boolean) => {
      restoring = value;
    },
    mount: () => renderHook(() => useHook(subject !== null, restoring), { wrapper }),
  };
}

function authorizePage(strict = false) {
  const auth = {
    signIn: vi.fn((_returnPath: string) => Promise.resolve()),
    signOut: vi.fn((_returnPath: string) => Promise.resolve()),
    displayName: vi.fn((): Promise<string | null> => Promise.resolve('Ada')),
  };
  const page = renderPage(
    (signedIn, restoring) =>
      useSuiteAuthorize({ query: AUTHORIZE_QUERY, restoring, signedIn, auth: { ...auth } }),
    strict,
  );
  return { ...page, auth };
}

describe('useSuiteAuthorize', () => {
  it.each([false, true])(
    'signs in once and comes back to the request, strict %s',
    async (strict) => {
      const { mount, auth } = authorizePage(strict);
      const { rerender } = mount();
      await settled();
      rerender();
      await settled();
      expect(auth.signIn.mock.calls).toEqual([[AUTHORIZE_PATH]]);
    },
  );

  it('stops after a sign-in that came back without a session, until the user retries', async () => {
    const { mount, auth } = authorizePage();
    mount();
    await settled();
    cleanup();
    const { result } = mount();
    await settled();
    expect(auth.signIn).toHaveBeenCalledTimes(1);
    expect(result.current.state).toEqual({ type: 'failed', code: 'unauthenticated' });

    act(() => {
      result.current.retry();
    });
    await settled();
    expect(auth.signIn).toHaveBeenCalledTimes(2);
  });

  it('allows the next sign-in for the same request after one succeeded', async () => {
    const { mount, auth, signInAs } = authorizePage();
    mount();
    await settled();
    cleanup();
    signInAs('a');
    mount();
    await settled();
    cleanup();
    signInAs(null);
    mount();
    await settled();
    expect(auth.signIn).toHaveBeenCalledTimes(2);
  });

  it('waits for the session and shows a failed sign-in', async () => {
    const { mount, auth, setRestoring } = authorizePage();
    auth.signIn.mockRejectedValueOnce(Object.assign(new Error(), { code: 'sign_in_cancelled' }));
    setRestoring(true);
    const { result, rerender } = mount();
    await settled();
    expect(auth.signIn).not.toHaveBeenCalled();
    setRestoring(false);
    rerender();
    await settled();
    expect(result.current.state).toEqual({ type: 'failed', code: 'sign_in_cancelled' });
  });

  it('asks for consent without a name when the identity cannot be loaded', async () => {
    const { mount, auth, signInAs, navigate } = authorizePage();
    auth.displayName.mockRejectedValue(new Error('offline'));
    signInAs('a');
    const { result } = mount();
    await settled();
    expect(result.current).toMatchObject({ state: { type: 'consent' }, displayName: null });

    await act(() => result.current.approve());
    expect(navigate.mock.calls).toEqual([['https://beta.example/approved']]);
    expect(result.current.preview).toEqual(preview);
  });

  it('keeps the new account when the answer for the old one arrives', async () => {
    const { mount, auth, server, signInAs, navigate } = authorizePage();
    server.preview = { ...preview, autoApprove: true };
    signInAs('a');
    server.holdNext = 1;
    const { result, rerender } = mount();
    await settled();

    server.preview = preview;
    signInAs('b');
    rerender();
    await settled();
    server.held[0]?.release();
    await settled();

    expect(result.current).toMatchObject({ state: { type: 'consent' }, displayName: 'Ada' });
    expect(auth.signIn).not.toHaveBeenCalled();
    expect(navigate).not.toHaveBeenCalled();
    expect(server.requests).not.toContain('POST /suite/authorizations');
  });

  it('does not redirect the new account with the consent of the old one', async () => {
    const { mount, auth, server, signInAs, navigate } = authorizePage();
    signInAs('a');
    const { result, rerender } = mount();
    await settled();
    server.holdNext = 1;
    let approval = Promise.resolve();
    act(() => {
      approval = result.current.approve();
    });
    expect(result.current).toMatchObject({ state: { type: 'submitting' }, preview });
    await settled();
    signInAs('b');
    rerender();
    server.held[0]?.release();
    await act(() => approval);
    await settled();

    expect(navigate).not.toHaveBeenCalled();
    expect(auth.signIn).not.toHaveBeenCalled();
    expect(result.current.state.type).toBe('consent');
  });

  it('switches the account with one sign-in, then asks the new account', async () => {
    const { mount, auth, server, signInAs } = authorizePage();
    server.preview = { ...preview, hintMismatch: true };
    signInAs('a');
    const { result, rerender } = mount();
    await settled();
    expect(result.current.state.type).toBe('hint_mismatch');

    let finishSignIn = (): void => undefined;
    auth.signIn.mockImplementationOnce(
      () =>
        new Promise<void>((resolve) => {
          finishSignIn = resolve;
        }),
    );
    auth.signOut.mockImplementationOnce(() => {
      signInAs(null);
      return Promise.resolve();
    });
    let switched = Promise.resolve();
    act(() => {
      switched = result.current.switchAccount();
    });
    await settled();
    rerender();
    await settled();
    expect(result.current.switching).toBe(true);
    expect(auth.signOut.mock.calls).toEqual([[AUTHORIZE_PATH]]);
    expect(auth.signIn.mock.calls).toEqual([[AUTHORIZE_PATH]]);

    server.preview = preview;
    signInAs('b');
    finishSignIn();
    rerender();
    await act(() => switched);
    await settled();
    expect(result.current).toMatchObject({ state: { type: 'consent' }, switching: false });
    expect(auth.signIn).toHaveBeenCalledTimes(1);

    signInAs(null);
    rerender();
    await settled();
    expect(result.current.state.type).toBe('login');
    expect(auth.signIn).toHaveBeenCalledTimes(2);
  });

  it('shows a failed account switch and starts over on retry', async () => {
    const { mount, auth, signInAs } = authorizePage();
    signInAs('a');
    const { result } = mount();
    await settled();
    auth.signOut.mockRejectedValueOnce(new Error('offline'));
    await act(() => result.current.switchAccount());
    expect(result.current).toMatchObject({
      state: { type: 'failed', code: 'suite_unavailable' },
      switching: false,
    });
    expect(auth.signIn).not.toHaveBeenCalled();
    act(() => {
      result.current.retry();
    });
    await settled();
    expect(result.current.state.type).toBe('consent');
  });
});

describe('useSuiteLinked', () => {
  const CALLBACK = `${ORIGIN}/suite/linked?state=uuid-1&request=request&code=code`;

  function linkedPage(strict = false) {
    const signIn = vi.fn((_returnPath: string) => Promise.resolve());
    const onConnectedApps = vi.fn<(token: string | undefined) => void>();
    const page = renderPage(
      (signedIn, restoring) =>
        useSuiteLinked({ url: CALLBACK, restoring, signedIn, auth: { signIn }, onConnectedApps }),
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

  it('signs in with the callback as return path, once, and again on retry', async () => {
    const { mount, signIn } = linkedPage();
    mount();
    await settled();
    cleanup();
    const { result } = mount();
    await settled();
    const path = '/suite/linked?state=uuid-1&request=request&code=code';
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
